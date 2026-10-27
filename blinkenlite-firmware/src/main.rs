//! This example uses the RP Pico W board Wifi chip (cyw43).
//! Connects to specified Wifi network and creates a TCP endpoint on port 1234.

#![no_std]
#![no_main]
#![allow(async_fn_in_trait)]

use blinkenlite_types::{Frame, PIXEL_COUNT};
use cyw43::{JoinOptions, aligned_bytes};
use cyw43_pio::{PioSpi, RM2_CLOCK_DIVIDER};
use defmt::*;
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_net::tcp::{TcpListener, TcpSocket};
use embassy_net::{StackStorage, StaticPool};
use embassy_rp::clocks::RoscRng;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH0, DMA_CH1, DMA_CH2, PIO0};
use embassy_rp::pio::{InterruptHandler, Pio};
use embassy_rp::pio_programs::ws2812::{self, PioWs2812, PioWs2812Program};
use embassy_rp::{bind_interrupts, dma};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, Receiver};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::{Read, Write};
use panic_probe as _;
use static_cell::{ConstStaticCell, StaticCell};

bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => InterruptHandler<PIO0>;
    DMA_IRQ_0 => dma::InterruptHandler<DMA_CH0>, dma::InterruptHandler<DMA_CH1>, dma::InterruptHandler<DMA_CH2>;
});

const WIFI_NETWORK: &str = core::env!("WIFI_NETWORK"); // change to your network SSID
const WIFI_PASSWORD: &str = core::env!("WIFI_PASSWORD"); // change to your network password

#[embassy_executor::task]
async fn cyw43_task(
    runner: cyw43::Runner<
        'static,
        cyw43::SpiBus<Output<'static>, PioSpi<'static, PIO0, 0>>,
        cyw43::Cyw43439,
    >,
) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static>) -> ! {
    runner.run().await
}

// 30Hz, 5 s
const FRAME_BUFFER_SIZE: usize = 30 * 5;
const FRAME_PERIOD: Duration = Duration::from_millis(4);

#[embassy_executor::task]
async fn frame_consumer(
    receiver: Receiver<'static, CriticalSectionRawMutex, Frame, FRAME_BUFFER_SIZE>,
    mut rgbled: PioWs2812<'static, PIO0, 1, ws2812::Grb>,
) {
    let mut fps_deadline = Instant::now();
    let mut deadline = Instant::now();
    let mut frames_blitted = 0;
    loop {
        let frame = receiver.receive().await;
        Timer::at(deadline).await;
        rgbled.write_slice(&frame.0).await;
        frames_blitted += 1;
        deadline = Instant::now() + FRAME_PERIOD;

        if Instant::now() > fps_deadline {
            info!("{} FPS", frames_blitted / 5);
            fps_deadline = Instant::now() + Duration::from_secs(5);
            frames_blitted = 0;
        }
    }
}

#[embassy_executor::main(
    executor = "embassy_rp::executor::Executor",
    entry = "cortex_m_rt::entry"
)]
async fn main(spawner: Spawner) {
    info!("Hello World!");

    let p = embassy_rp::init(Default::default());
    let mut rng = RoscRng;

    let fw = aligned_bytes!("../cyw43-firmware/43439A0.bin");
    let clm = aligned_bytes!("../cyw43-firmware/43439A0_clm.bin");
    let nvram = aligned_bytes!("../cyw43-firmware/nvram_rp2040.bin");

    // To make flashing faster for development, you may want to flash the firmwares independently
    // at hardcoded addresses, instead of baking them into the program with `include_bytes!`:
    //     probe-rs download 43439A0.bin --binary-format bin --chip RP2040 --base-address 0x10100000
    //     probe-rs download 43439A0_clm.bin --binary-format bin --chip RP2040 --base-address 0x10140000
    //let fw = unsafe { core::slice::from_raw_parts(0x10100000 as *const u8, 230321) };
    //let clm = unsafe { core::slice::from_raw_parts(0x10140000 as *const u8, 4752) };

    let pwr = Output::new(p.PIN_23, Level::Low);
    let cs = Output::new(p.PIN_25, Level::High);
    let mut pio = Pio::new(p.PIO0, Irqs);
    let spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        RM2_CLOCK_DIVIDER,
        pio.irq0,
        cs,
        p.PIN_24,
        p.PIN_29,
        dma::Channel::new(p.DMA_CH0, Irqs),
        dma::Channel::new(p.DMA_CH1, Irqs),
    );

    static STATE: StaticCell<cyw43::State> = StaticCell::new();
    let state = STATE.init(cyw43::State::new());
    let (net_device, mut control, runner) = cyw43::new(state, pwr, spi, fw, nvram).await;
    spawner.spawn(unwrap!(cyw43_task(runner)));

    control.init(clm).await;
    control
        .set_power_management(cyw43::PowerManagementMode::None)
        .await;

    // Generate random seed
    let seed = rng.next_u64();

    // Init network stack
    static STACK: StaticCell<StackStorage> = StaticCell::new();
    // cyw43 receives each frame with its bus headers straight into these buffers.
    static POOL: StaticPool<{ cyw43::RX_BUF_SIZE }, 16, { cyw43::RX_BUF_ALIGN }> =
        StaticPool::new();
    let (stack, runner) = embassy_net::Stack::new(STACK.init(StackStorage::new()), &POOL, seed);

    // Add the network interface to the stack.
    static DEVICE: StaticCell<cyw43::NetDriver<'static>> = StaticCell::new();
    let iface = unwrap!(stack.add_iface_borrowed(DEVICE.init(net_device)));
    unwrap!(iface.set_dhcpv4(Some(Default::default())));

    spawner.spawn(unwrap!(net_task(runner)));

    while let Err(err) = control
        .join(WIFI_NETWORK, JoinOptions::new(WIFI_PASSWORD.as_bytes()))
        .await
    {
        info!("join failed: {:?}", err);
    }

    info!("waiting for link...");
    iface.wait_link_up().await;

    info!("waiting for DHCP...");
    iface.wait_config_up().await;

    // And now we can use it!
    info!("Stack is up!");

    static FRAME_CHANNEL: ConstStaticCell<
        Channel<CriticalSectionRawMutex, Frame, FRAME_BUFFER_SIZE>,
    > = ConstStaticCell::new(Channel::new());
    let frame_channel = FRAME_CHANNEL.take();
    let frame_tx = frame_channel.sender();

    let mut rx_buffer = [0; 4096];
    let mut tx_buffer = [0; 4096];

    let mut listener = unwrap!(TcpListener::new(stack));
    unwrap!(listener.listen(1234));

    let program = PioWs2812Program::new(&mut pio.common);
    let rgbled = PioWs2812::new(
        &mut pio.common,
        pio.sm1,
        p.PIN_17,
        p.DMA_CH2,
        Irqs,
        &program,
    );
    spawner.spawn(unwrap!(frame_consumer(frame_channel.receiver(), rgbled)));

    loop {
        control.gpio_set(0, false).await;
        info!("Listening on TCP:1234...");
        let token = match listener.accept().await {
            Ok(token) => token,
            Err(e) => {
                warn!("accept error: {:?}", e);
                continue;
            }
        };
        let mut socket = unwrap!(TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer));
        socket.set_timeout(Some(Duration::from_secs(10)));
        if let Err(e) = socket.accept(token).await {
            warn!("accept error: {:?}", e);
            continue;
        }

        info!("Received connection from {:?}", socket.remote_addr());
        control.gpio_set(0, true).await;

        loop {
            let mut frame_buf = [0; 3 * PIXEL_COUNT];
            if let Err(err) = socket.read_exact(&mut frame_buf).await {
                warn!("read error: {:?}", err);
                break;
            }
            let mut frame = Frame::default();
            for (index, pixel) in frame.0.iter_mut().enumerate() {
                pixel.r = frame_buf[index * 3];
                pixel.g = frame_buf[(index * 3) + 1];
                pixel.b = frame_buf[(index * 3) + 2];
            }
            frame_tx.send(frame).await;

            match socket.write_all(&[0]).await {
                Ok(()) => {}
                Err(e) => {
                    warn!("write error: {:?}", e);
                    break;
                }
            };
        }
    }
}
