use embassy_stm32::dsihost::panel::DsiPanel;
use static_cell::ConstStaticCell;

use crate::glass::Glass;

const BARS: [u16; 8] = [0xFFFF, 0xFFE0, 0x07FF, 0x07E0, 0xF81F, 0xF800, 0x001F, 0x0000];

pub struct Framebuffer {
    pixels: [[u16; Self::WIDTH]; Self::HEIGHT],
}

impl Framebuffer {
    pub const WIDTH: usize = Glass::ACTIVE_WIDTH as usize;
    pub const HEIGHT: usize = Glass::ACTIVE_HEIGHT as usize;

    pub fn take() -> &'static mut Self {
        static FB: ConstStaticCell<Framebuffer> = ConstStaticCell::new(Framebuffer {
            pixels: [[0; Framebuffer::WIDTH]; Framebuffer::HEIGHT],
        });
        FB.take()
    }

    pub fn as_ptr(&self) -> *const u16 {
        self.pixels.as_ptr().cast()
    }

    pub fn draw_bars(&mut self) {
        for y in 0..Self::HEIGHT {
            self.draw_bars_row(y, false);
        }
    }

    pub fn draw_bars_row(&mut self, y: usize, inverted: bool) {
        for (x, px) in self.pixels[y].iter_mut().enumerate() {
            let color = BARS[x * BARS.len() / Self::WIDTH];
            *px = if inverted { !color } else { color };
        }
    }
}
