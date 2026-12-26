use super::{DriveSpeed, SpeedResult};
use crate::prefs;
use std::{
    fs,
    io::{Read, Write},
    net::Ipv4Addr,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
fn mbps(bytes: u64, seconds: f64) -> f64 {
    if seconds <= 0.0 {
        return 0.0;
    }
    (bytes as f64 * 8.0) / (seconds * 1_000_000.0)
}

pub async fn speed_test_drive(folder: Option<String>) -> Result<DriveSpeed, String> {
    let folder = folder
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| prefs::snapshot().download_dir);
    crate::async_rt::spawn_blocking(move || {
        fs::create_dir_all(&folder).map_err(|e| format!("Cannot create test folder: {e}"))?;
        let size: u64 = 32 * 1024 * 1024;
        let chunk = vec![0xa5u8; 1024 * 1024];
        let start = Instant::now();
        let temp_path = {
            let mut file = tempfile::Builder::new()
                .prefix(".siphon-speed-")
                .suffix(".tmp")
                .tempfile_in(&folder)
                .map_err(|e| format!("Could not create test file: {e}"))?;
            let mut written = 0u64;
            while written < size {
                let n = (size - written).min(chunk.len() as u64) as usize;
                file.write_all(&chunk[..n])
                    .map_err(|e| format!("Write failed: {e}"))?;
                written += n as u64;
            }
            file.as_file()
                .sync_all()
                .map_err(|e| format!("Flush failed: {e}"))?;
            file.into_temp_path()
        };
        let write_secs = start.elapsed().as_secs_f64();

        let start = Instant::now();
        let mut read_total = 0u64;
        {
            let mut file =
                fs::File::open(&temp_path).map_err(|e| format!("Could not open test file: {e}"))?;
            let mut buffer = vec![0u8; 1024 * 1024];
            loop {
                let n = file
                    .read(&mut buffer)
                    .map_err(|e| format!("Read failed: {e}"))?;
                if n == 0 {
                    break;
                }
                read_total += n as u64;
            }
        }
        let read_secs = start.elapsed().as_secs_f64();
        let _ = temp_path.close();
        Ok(DriveSpeed {
            write_mbps: mbps(size, write_secs),
            read_mbps: mbps(read_total, read_secs),
            bytes: size,
            detail: format!(
                "32 MiB write + read test in {folder} (read throughput may reflect OS file cache)"
            ),
        })
    })
    .await
    .map_err(|e| format!("Speed test failed: {e}"))?
}

pub async fn speed_test_network() -> Result<SpeedResult, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| format!("Could not open test socket: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("Could not read test socket address: {e}"))?;
    let size: u64 = 64 * 1024 * 1024;
    let writer_task = crate::async_rt::spawn(async move {
        let mut stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        let chunk = vec![0x5au8; 256 * 1024];
        let mut remaining = size;
        while remaining > 0 {
            let n = remaining.min(chunk.len() as u64) as usize;
            stream.write_all(&chunk[..n]).await?;
            remaining -= n as u64;
        }
        stream.shutdown().await?;
        Ok::<(), std::io::Error>(())
    });
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
        .await
        .map_err(|_| "Network test timed out".to_string())?
        .map_err(|e| format!("Could not accept test connection: {e}"))?;
    let start = Instant::now();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut buf))
            .await
            .map_err(|_| "Network test timed out".to_string())?
            .map_err(|e| format!("Network test read failed: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
    }
    let seconds = start.elapsed().as_secs_f64();
    writer_task
        .await
        .map_err(|e| format!("Network test writer failed: {e}"))?
        .map_err(|e| format!("Network test write failed: {e}"))?;
    if total != size {
        return Err(format!("Network test transferred {total} of {size} bytes"));
    }
    Ok(SpeedResult {
        mbps: mbps(total, seconds),
        bytes: total,
        seconds,
        detail: "64 MiB local TCP loopback throughput".to_string(),
    })
}
