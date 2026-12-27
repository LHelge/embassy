#![no_std]
#![no_main]

use defmt::info;
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_stm32::dsihost::panel::DsiPanel;
use embassy_stm32::dsihost::{
    self, DsiColor, DsiHost, DsiHostMode, DsiHostPhyConfig, DsiHostPhyLanes, DsiHostPhyTimings, DsiVideoConfig,
    DsiVideoMode,
};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::icache::Icache;
use embassy_stm32::ltdc::{self, Ltdc, LtdcLayer, LtdcLayerConfig, PixelFormat};
use embassy_stm32::rcc::{self, DsiHostPllConfig};
use embassy_stm32::time::Hertz;
use embassy_stm32::{Config, bind_interrupts, peripherals};
use embassy_stm32u5g9nj_examples::framebuffer::Framebuffer;
use embassy_stm32u5g9nj_examples::glass::Glass;
use embassy_time::{Duration, Timer, with_timeout};
use panic_probe as _;

bind_interrupts!(
    struct Irqs {
        LTDC => ltdc::InterruptHandler<peripherals::LTDC>;
        DSI => dsihost::InterruptHandler<peripherals::DSIHOST>;
    }
);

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

    let fb0 = Framebuffer::take();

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
    ltdc.init_layer(&layer, None);

    fb0.draw_bars();

    ltdc.set_buffer(LtdcLayer::Layer1, fb0.as_ptr().cast()).await.unwrap();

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

    info!("DSI version: {:#010x}", dsi.get_version());
    info!("Lane byte clock: {}", rcc::frequency::<peripherals::DSIHOST>());
    info!("Pixel clock: {}", rcc::frequency::<peripherals::LTDC>());

    backlight.set_high();

    let mut y = 0;
    loop {
        fb0.draw_bars_row(y, false);
        y = (y + 1) % Framebuffer::HEIGHT;
        fb0.draw_bars_row(y, true);
        ltdc.wait_line(ltdc.total_height()).await;
    }
}
