use anyhow::{Context, anyhow};
use blinkenlite_types::PIXEL_COUNT;
use clap::{Parser, Subcommand};
use itertools::Itertools;
use rand::rngs::SmallRng;
use rand::seq::SliceRandom;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// CLI tool for managing foamer configs.
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Send over the network
    Send {
        /// Address of device
        device: SocketAddr,
        #[command(subcommand)]
        mode: Mode,
    },
}

#[derive(Subcommand, Debug)]
enum Mode {
    /// Send one animation and exit
    Single { file: PathBuf },
    /// Shuffle through animations in `dir`
    Shuffle { dir: PathBuf },
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    match args.command {
        Command::Send { device, mode } => handle_network(device, mode),
    }
}

fn send(socket: &mut TcpStream, path: PathBuf) -> anyhow::Result<()> {
    println!("Sending {}", path.display());
    let mut response = [0u8];
    let animation = &std::fs::read(&path).context("Failed to read animation file")?;
    let (frames, rest) = animation.as_chunks::<{ PIXEL_COUNT * 3 }>();
    if !rest.is_empty() {
        return Err(anyhow!(
            "Number of elements was not a multiple of {} (3 bytes per pixel in strand). Animation length was: {}",
            PIXEL_COUNT * 3,
            animation.len()
        ));
    }
    for frame in frames {
        socket.write_all(frame).context("Send frame")?;
        socket.read_exact(&mut response)?;
        if response[0] != 0 {
            return Err(anyhow!("Bad response code {}", response[0]));
        }
    }
    Ok(())
}

fn shuffle(mut socket: TcpStream, dir: PathBuf) -> anyhow::Result<()> {
    let mut rng: SmallRng = rand::make_rng();
    let mut animations = dir
        .read_dir()
        .context("Read dir")?
        .filter_ok(|animation| {
            animation.path().extension().and_then(|ext| ext.to_str()) == Some("ani")
        })
        .collect::<Result<Vec<_>, _>>()
        .context("Read dir entry")?;
    loop {
        animations.shuffle(&mut rng);
        for animation in animations.iter() {
            send(&mut socket, animation.path())
                .with_context(|| format!("Send single {}", animation.path().display()))?;
        }
    }
}

fn handle_network(device: SocketAddr, mode: Mode) -> anyhow::Result<()> {
    println!("Connecting to {device}");
    let mut socket = TcpStream::connect_timeout(&device, Duration::from_secs(10))
        .context("Connect to device")?;
    match mode {
        Mode::Single { file } => {
            send(&mut socket, file.clone()).with_context(|| format!("Send {}", file.display()))?
        }
        Mode::Shuffle { dir } => shuffle(socket, dir)?,
    }

    Ok(())
}
