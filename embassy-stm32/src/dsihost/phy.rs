//! DSIHOST Physical Layer (PHY)

use super::{DsiHost, Instance};
#[cfg(dsihost_u5)]
use crate::pac::dsihost::vals::{DphyBand, NumberOfLanes};
#[cfg(dsihost_u5)]
use crate::pac::rcc::vals::Dsisel;
#[cfg(dsihost_u5)]
use crate::rcc::dsi::select_kernel_clock;
use crate::rcc::get_freqs;
use crate::time::Hertz;
#[cfg(dsihost_u5)]
use crate::wait::{try_until, wait_for_us};

#[cfg(dsihost_u5)]
const HS_SLEW_RATE: u8 = 0x0E;

/// Number of DSI PHY data lanes
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum DsiHostPhyLanes {
    /// One data lane
    One = 0,
    /// Two data lanes
    Two = 1,
}

/// Transition times of the DSI PHY lanes between high speed and low power, in lane byte clock cycles
#[derive(Clone, Copy)]
pub struct DsiHostPhyTimings {
    /// Clock high speed to low power timing
    pub clock_hs2lp: u16,

    /// Clock low power to high speed timing
    pub clock_lp2hs: u16,

    /// Data high speed to low power timing
    #[cfg(dsihost_v1)]
    pub data_hs2lp: u8,

    /// Data high speed to low power timing
    #[cfg(dsihost_u5)]
    pub data_hs2lp: u16,

    /// Data low power to high speed timing
    #[cfg(dsihost_v1)]
    pub data_lp2hs: u8,

    /// Data low power to high speed timing
    #[cfg(dsihost_u5)]
    pub data_lp2hs: u16,
}

/// DSI PHY Configuration
#[non_exhaustive]
pub struct DsiHostPhyConfig {
    /// Number of DSI PHY lanes
    pub lanes: DsiHostPhyLanes,

    /// Stop wait time. Minimum wait period to request a high speed transmission after the stop state
    pub stop_wait_time: u8,

    /// D-PHY automatic clock lane control. Stops providing clock automatically.
    pub acr: bool,

    /// Enable CRC RX enable
    pub crc_rx: bool,

    /// Enable ECC RX enable
    pub ecc_rx: bool,

    /// EoTp RX enable
    pub eotp_rx: bool,

    /// EoTp TX enable
    pub eotp_tx: bool,

    /// Bus Turnaround enable
    pub bta: bool,

    /// Lane transition timings
    pub timings: DsiHostPhyTimings,

    /// Data maximum read time
    pub data_mrd: u16,

    /// Swap the two pins of the clock lane
    pub swap_clock_pins: bool,

    /// Swap the two pins of each data lane, indexed by lane number
    pub swap_data_pins: [bool; 2],
}

impl DsiHostPhyConfig {
    /// Create a configuration with a stop wait time of 10 and all optional features disabled
    pub fn new(lanes: DsiHostPhyLanes, timings: DsiHostPhyTimings) -> Self {
        Self {
            lanes,
            stop_wait_time: 10,
            acr: false,
            crc_rx: false,
            ecc_rx: false,
            eotp_rx: false,
            eotp_tx: false,
            bta: false,
            timings,
            data_mrd: 0,
            swap_clock_pins: false,
            swap_data_pins: [false; 2],
        }
    }
}

fn escape_divider(clock: Hertz) -> u8 {
    const ESCAPE_TARGET_HZ: u32 = 20_000_000;
    let div = clock.0.div_ceil(ESCAPE_TARGET_HZ).max(2);
    assert!(div <= 32, "DSI escape clock divider out of range");
    div as u8
}

#[cfg(dsihost_u5)]
impl<'d, T: Instance> DsiHost<'d, T> {
    pub(super) async fn power_up_phy(&mut self) {
        select_kernel_clock(Dsisel::Pll3P);

        T::regs().bcfgr().modify(|w| w.set_pwrup(true));
        wait_for_us(2_000).await;
    }

    pub(super) async fn start_phy(&mut self, config: &DsiHostPhyConfig) -> Result<(), super::Error> {
        self.enable();

        let escape_div = escape_divider(T::frequency());
        T::regs().ccr().modify(|w| w.set_txeckdiv(escape_div));

        T::regs()
            .pconfr()
            .modify(|w| w.set_nl(NumberOfLanes::from_bits(config.lanes as u8)));

        T::regs().wpcr0().modify(|w| {
            w.set_swcl(config.swap_clock_pins);
            w.set_swdl(0, config.swap_data_pins[0]);
            w.set_swdl(1, config.swap_data_pins[1]);
        });

        T::regs().pctlr().modify(|w| w.set_den(true));

        let phy_clock = unsafe { get_freqs() }
            .dsi_phy
            .to_hertz()
            .expect("DSI PHY clock must be enabled before init");

        let (band, hs_prepare_offset) = match phy_clock.0 {
            80_000_000..100_000_000 => (DphyBand::Mhz80to100, 1),
            100_000_000..120_000_000 => (DphyBand::Mhz100to120, 0),
            120_000_000..160_000_000 => (DphyBand::Mhz120to160, 0),
            160_000_000..200_000_000 => (DphyBand::Mhz160to200, 1),
            200_000_000..240_000_000 => (DphyBand::Mhz200to240, 1),
            240_000_000..320_000_000 => (DphyBand::Mhz240to320, 0),
            320_000_000..390_000_000 => (DphyBand::Mhz320to390, 1),
            390_000_000..450_000_000 => (DphyBand::Mhz390to450, 2),
            450_000_000..=510_000_000 => (DphyBand::Mhz450to510, 2),
            _ => panic!("DSI PHY clock must be >= 80MHz and <= 510MHz"),
        };

        T::regs().dpcbcr().modify(|w| w.set_bc(band));
        T::regs().dpcsrcr().modify(|w| w.set_src(HS_SLEW_RATE));
        for lane in 0..2 {
            T::regs().dpdlbcr(lane).modify(|w| w.set_bc(band));
            T::regs().dpdlsrcr(lane).modify(|w| w.set_src(HS_SLEW_RATE));
            T::regs().dpdlhsocr(lane).modify(|w| w.set_hsprpo(hs_prepare_offset));
        }

        T::regs().pctlr().modify(|w| w.set_cke(true));

        let two_lanes = matches!(config.lanes, DsiHostPhyLanes::Two);
        let result = try_until(
            async || {
                let psr = T::regs().psr().read();
                psr.pssc() && psr.pss(0) && (!two_lanes || psr.pss(1))
            },
            1_000_000,
        )
        .await;

        self.disable();
        result.map_err(|_| super::Error::PhyTimeout)?;

        select_kernel_clock(Dsisel::DsiPhyDiv8);

        Ok(())
    }
}

impl<'d, T: Instance> DsiHost<'d, T> {
    /// Initialize DSI D-PHY
    pub fn phy_init(&mut self, config: &DsiHostPhyConfig) {
        let lane_clock = T::frequency();

        let escape_div = escape_divider(lane_clock);
        let tx_escape_clock = lane_clock / escape_div;

        // Timeout clock: target ~= 1 MHz
        const TIMEOUT_TARGET_HZ: u32 = 1_000_000;
        let timeout_div = ((lane_clock.0 + (TIMEOUT_TARGET_HZ / 2)) / TIMEOUT_TARGET_HZ) as u8;
        assert!(timeout_div > 0, "DSI timeout clock divider out of range");
        let timeout_clock = lane_clock / timeout_div;

        #[cfg(feature = "defmt")]
        {
            debug!(
                "DSI lane byte clock: {} tx escape clock: {} timeout clock: {}",
                lane_clock, tx_escape_clock, timeout_clock
            );
        }

        self.lane_byte_clock = Some(lane_clock).into();
        self.tx_escape_clock = Some(tx_escape_clock).into();
        self.timeout_clock = Some(timeout_clock).into();

        self.phy_clock_enable(true);

        T::regs().clcr().modify(|w| {
            w.set_dpcc(true);
            w.set_acr(config.acr);
        });

        T::regs().pconfr().modify(|w| {
            w.set_nl(crate::pac::dsihost::vals::NumberOfLanes::from_bits(config.lanes as u8));
            w.set_sw_time(config.stop_wait_time);
        });

        T::regs().ccr().modify(|w| {
            w.set_tockdiv(timeout_div);
            w.set_txeckdiv(escape_div);
        });

        #[cfg(dsihost_v1)]
        {
            let clocks = unsafe { get_freqs() };
            let phy_clock = clocks
                .dsi_phy
                .to_hertz()
                .expect("DSI PHY clock must be enabled before init");

            // Calculate UIX4
            let uix4 = 4_000_000_000u32 / phy_clock.0;
            let uix4 = uix4.max(1).min(63) as u8;
            T::regs().wpcr0().modify(|w| {
                w.set_uix4(uix4);
                w.set_swcl(config.swap_clock_pins);
                w.set_swdl(0, config.swap_data_pins[0]);
                w.set_swdl(1, config.swap_data_pins[1]);
            });
        }

        T::regs().pcr().modify(|w| {
            w.set_crcrxe(config.crc_rx);
            w.set_eccrxe(config.ecc_rx);
            w.set_etrxe(config.eotp_rx);
            w.set_ettxe(config.eotp_tx);
            w.set_btae(config.bta);
        });

        T::regs().cltcr().modify(|w| {
            w.set_hs2lp_time(config.timings.clock_hs2lp);
            w.set_lp2hs_time(config.timings.clock_lp2hs);
        });

        T::regs().dltcr().modify(|w| {
            #[cfg(dsihost_v1)]
            w.set_mrd_time(config.data_mrd);
            w.set_hs2lp_time(config.timings.data_hs2lp);
            w.set_lp2hs_time(config.timings.data_lp2hs);
        });

        #[cfg(dsihost_u5)]
        T::regs().dltrcr().modify(|w| w.set_mrd_time(config.data_mrd));
    }

    /// Enable the PHY clocks and digital domain
    fn phy_clock_enable(&mut self, enable: bool) {
        T::regs().pctlr().modify(|w| {
            // Enable D-PHY clock lane module
            w.set_cke(enable);
            // Enable digital section of D-PHY
            w.set_den(enable);
        });
    }
}
