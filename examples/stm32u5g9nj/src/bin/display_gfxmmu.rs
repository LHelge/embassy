#![no_std]
#![no_main]

//! Same picture as `display_videomode`, with the framebuffer behind the GFXMMU.
//!
//! The corners of the 480x480 framebuffer are never visible on the round panel. The GFXMMU
//! presents a full framebuffer to the LTDC and the CPU, but only the blocks inside the circle
//! are backed by SRAM.

use defmt::info;
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_stm32::dsihost::panel::DsiPanel;
use embassy_stm32::dsihost::{
    self, DsiColor, DsiHost, DsiHostMode, DsiHostPhyConfig, DsiHostPhyLanes, DsiHostPhyTimings, DsiVideoConfig,
    DsiVideoMode,
};
use embassy_stm32::gfxmmu::{self, BLOCK_SIZE, BufferConfig, Gfxmmu, LutLine};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::icache::Icache;
use embassy_stm32::ltdc::{self, Ltdc, LtdcLayer, LtdcLayerConfig, PixelFormat};
use embassy_stm32::rcc::{self, DsiHostPllConfig};
use embassy_stm32::time::Hertz;
use embassy_stm32::{Config, bind_interrupts, peripherals};
use embassy_stm32u5g9nj_examples::glass::Glass;
use embassy_time::{Duration, Timer, with_timeout};
use panic_probe as _;
use static_cell::ConstStaticCell;

bind_interrupts!(
    struct Irqs {
        LTDC => ltdc::InterruptHandler<peripherals::LTDC>;
        DSI => dsihost::InterruptHandler<peripherals::DSIHOST>;
        GFXMMU => gfxmmu::InterruptHandler<peripherals::GFXMMU>;
    }
);

const WIDTH: usize = Glass::ACTIVE_WIDTH as usize;
const HEIGHT: usize = Glass::ACTIVE_HEIGHT as usize;

/// Address where the GFXMMU presents buffer 0
const VIRTUAL_BUFFER: *mut u16 = 0x2400_0000 as *mut u16;
/// Every line in the virtual buffer is 192 blocks
const VIRTUAL_PITCH: usize = 192 * BLOCK_SIZE as usize;

const PIXELS_PER_BLOCK: usize = BLOCK_SIZE as usize / size_of::<u16>();

const LUT: [LutLine; HEIGHT] = round_lut();

/// Number of blocks inside the circle
const VISIBLE_BLOCKS: usize = {
    let last = LUT[HEIGHT - 1];
    (last.line_offset_blocks + last.last_block as i32 + 1) as usize
};

#[repr(C, align(16))]
struct PhysicalBuffer([u8; VISIBLE_BLOCKS * BLOCK_SIZE as usize]);

static PHYSICAL_BUFFER: ConstStaticCell<PhysicalBuffer> =
    ConstStaticCell::new(PhysicalBuffer([0; VISIBLE_BLOCKS * BLOCK_SIZE as usize]));

/// Map the blocks of each line that are at least partly inside the circle
const fn round_lut() -> [LutLine; HEIGHT] {
    const RADIUS: usize = WIDTH / 2;

    let mut lut = [LutLine {
        enabled: false,
        first_block: 0,
        last_block: 0,
        line_offset_blocks: 0,
    }; HEIGHT];

    let mut used_blocks = 0;
    let mut y = 0;
    while y < HEIGHT {
        // Distance from the center to the edge of the line closest to it, where the circle is widest
        let dy = if y < RADIUS { RADIUS - 1 - y } else { y - RADIUS };

        // Half the width of the circle, rounded up
        let square = RADIUS * RADIUS - dy * dy;
        let mut half_width = square.isqrt();
        if half_width * half_width < square {
            half_width += 1;
        }

        let first_block = (RADIUS - half_width) / PIXELS_PER_BLOCK;
        let last_block = (RADIUS + half_width - 1) / PIXELS_PER_BLOCK;
        lut[y] = LutLine {
            enabled: true,
            first_block: first_block as u8,
            last_block: last_block as u8,
            line_offset_blocks: used_blocks as i32 - first_block as i32,
        };

        used_blocks += last_block - first_block + 1;
        y += 1;
    }

    lut
}

const BARS: [u16; 8] = [0xFFFF, 0xFFE0, 0x07FF, 0x07E0, 0xF81F, 0xF800, 0x001F, 0x0000];

/// Draw one line in the virtual buffer, the GFXMMU discards the pixels outside the circle
fn draw_bars_row(y: usize, inverted: bool) {
    assert!(y < HEIGHT);
    for x in 0..WIDTH {
        let color = BARS[x * BARS.len() / WIDTH];
        let color = if inverted { !color } else { color };
        // SAFETY: x and y are inside the virtual buffer, which is only accessed through raw pointers
        unsafe { VIRTUAL_BUFFER.byte_add(y * VIRTUAL_PITCH).add(x).write_volatile(color) };
    }
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let dsi_pll = DsiHostPllConfig::new(125, 4, 2); // 500 MHz

    let mut config = Config::default();
    config.rcc.hse = Some(rcc::Hse {
        freq: Hertz::mhz(16),
        mode: rcc::HseMode::Oscillator,
    });
    config.rcc.pll1 = Some(rcc::Pll {
        source: rcc::PllSource::Hse,
        prediv: rcc::PllPreDiv::Div1,
        mul: rcc::PllMul::Mul10,
        fracn: None,
        divp: None,
        divq: None,
        divr: Some(rcc::PllDiv::Div1), // 160 MHz
    });
    config.rcc.sys = rcc::Sysclk::Pll1R;
    config.rcc.pll3 = Some(rcc::Pll {
        source: rcc::PllSource::Hse,
        prediv: rcc::PllPreDiv::Div4,
        mul: rcc::PllMul::Mul125,
        fracn: None,
        divp: Some(rcc::PllDiv::Div8), // 62.5 MHz
        divq: None,
        divr: Some(rcc::PllDiv::Div24), // 20.83 MHz
    });
    config.rcc.mux.ltdcsel = rcc::mux::Ltdcsel::Pll3R;
    config.rcc.dsi = Some(dsi_pll);

    let p = embassy_stm32::init(config);

    // enable ICACHE
    Icache::new(p.ICACHE).enable();

    let physical_buffer = PHYSICAL_BUFFER.take();
    info!(
        "Framebuffer: {} bytes, {} without GFXMMU",
        size_of_val(physical_buffer),
        WIDTH * HEIGHT * size_of::<u16>()
    );

    let mut gfxmmu = Gfxmmu::new(p.GFXMMU, Irqs, gfxmmu::Config::default());
    gfxmmu.set_buffer(
        0,
        BufferConfig {
            base_addr: &raw mut *physical_buffer as u32,
        },
    );
    for (line, entry) in LUT.iter().enumerate() {
        gfxmmu.set_lut_line(line, *entry);
    }

    // Reset display
    let mut dsi_reset = Output::new(p.PD5, Level::Low, Speed::Low);
    Timer::after_millis(20).await;
    dsi_reset.set_high();
    Timer::after_millis(150).await;

    let mut backlight = Output::new(p.PI6, Level::Low, Speed::Low);

    let mut dsi = DsiHost::new(p.DSIHOST, p.PF11);
    let mut ltdc = Ltdc::new(p.LTDC);

    ltdc.init(&Glass::ltdc_config());

    let layer = LtdcLayerConfig {
        layer: LtdcLayer::Layer1,
        pixel_format: PixelFormat::Rgb565,
        window_x0: 0,
        window_x1: Glass::ACTIVE_WIDTH,
        window_y0: 0,
        window_y1: Glass::ACTIVE_HEIGHT,
    };
    ltdc.init_layer_with_pitch(&layer, None, VIRTUAL_PITCH as u16);

    for y in 0..HEIGHT {
        draw_bars_row(y, false);
    }
    gfxmmu.take_status().unwrap();

    ltdc.set_buffer(LtdcLayer::Layer1, VIRTUAL_BUFFER.cast()).await.unwrap();

    let mut dsi_phy_config = DsiHostPhyConfig::new(
        DsiHostPhyLanes::Two,
        DsiHostPhyTimings {
            clock_hs2lp: 40,
            clock_lp2hs: 40,
            data_hs2lp: 12,
            data_lp2hs: 23,
        },
    );
    dsi_phy_config.stop_wait_time = 7;
    dsi_phy_config.bta = true;

    let mut video_config = DsiVideoConfig::default();
    video_config.mode = DsiVideoMode::Burst;
    video_config.color = DsiColor::Rgb888;
    video_config.bta = true;

    with_timeout(
        Duration::from_secs(5),
        dsi.start_panel::<Glass>(&dsi_phy_config, &DsiHostMode::Video(video_config)),
    )
    .await
    .expect("start_panel timed out")
    .unwrap();

    backlight.set_high();

    let mut y = 0;
    loop {
        draw_bars_row(y, false);
        y = (y + 1) % HEIGHT;
        draw_bars_row(y, true);
        ltdc.wait_line(ltdc.total_height()).await;
    }
}
