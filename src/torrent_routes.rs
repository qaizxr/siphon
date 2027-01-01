//! An authenticated, process-local SOCKS5 bridge for librqbit's outgoing TCP
//! connections. One session owns all pieces, even when peers use different NICs.
use crate::{adapters, prefs};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

const SOCKS_USER: &str = "siphon";

pub struct Relay {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct Route {
    ip: Ipv4Addr,
    received: Arc<AtomicU64>,
    rate: u64,
    credit: i64,
    tried: bool,
}

// Smooth weighted round robin. Always explore slow/idle links so a temporary
// stall cannot starve a network. Link speed is only a starting hint.
fn schedule(routes: &mut [Route]) -> Vec<Route> {
    // Give every new path an early peer, even for small swarms.
    if let Some(index) = routes.iter().position(|r| !r.tried) {
        routes[index].tried = true;
        let mut order = routes.to_vec();
        order.swap(0, index);
        return order;
    }
    let best = routes.iter().map(|r| r.rate).max().unwrap_or(0).max(1);
    let mut total = 0;
    for r in routes.iter_mut() {
        let weight = 1 + (r.rate.saturating_mul(7) / best) as i64;
        total += weight;
        r.credit += weight;
    }
    let mut order = routes.to_vec();
    order.sort_by_key(|r| std::cmp::Reverse(r.credit));
    if let Some(first) = order.first()
        && let Some(route) = routes.iter_mut().find(|r| r.ip == first.ip)
    {
        route.credit -= total;
    }
    order
}

fn refresh(old: &[Route]) -> Vec<Route> {
    let disabled = prefs::snapshot().disabled_adapters;
    let mut routes: Vec<Route> = adapters::list()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| {
            if adapters::is_disabled(&a, &disabled) {
                return None;
            }
            let ip: Ipv4Addr = a.ip.parse().ok()?;
            if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.is_link_local() {
                return None;
            }
            if let Some(prev) = old.iter().find(|r| r.ip == ip) {
                let bytes = prev.received.swap(0, Relaxed);
                return Some(Route {
                    rate: (prev.rate + bytes) / 2,
                    ..prev.clone()
                });
            }
            Some(Route {
                ip,
                received: Default::default(),
                rate: (a.speed / 8).clamp(125_000, 12_500_000),
                credit: 0,
                tried: false,
            })
        })
        .collect();
    // When no adapters are disabled and multi-adapter merging is not active
    // (0 or 1 physical adapter), use an unbound OS-routed socket so VPNs,
    // PPPoE, and VM virtual interfaces work instead of bypassing or failing.
    if disabled.is_empty() && routes.len() <= 1 {
        let prev_unbound = old.iter().find(|r| r.ip.is_unspecified());
        let rate = prev_unbound
            .map(|prev| {
                let bytes = prev.received.swap(0, Relaxed);
                (prev.rate + bytes) / 2
            })
            .unwrap_or(12_500_000);
        routes = vec![Route {
            ip: Ipv4Addr::UNSPECIFIED,
            received: prev_unbound.map(|p| p.received.clone()).unwrap_or_default(),
            rate,
            credit: 0,
            tried: prev_unbound.is_some_and(|p| p.tried),
        }];
    }
    routes
}

pub async fn start() -> io::Result<Relay> {
    start_with(refresh).await
}

async fn start_with(update: fn(&[Route]) -> Vec<Route>) -> io::Result<Relay> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let password = format!("{:032x}", rand::random::<u128>());
    let url = format!(
        "socks5h://{SOCKS_USER}:{password}@{}",
        listener.local_addr()?
    );
    let mut routes = tokio::task::spawn_blocking(move || update(&[]))
        .await
        .map_err(io::Error::other)?;
    let (tx, rx) = watch::channel(routes.iter().map(|r| r.ip).collect());
    let task = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(1),
            Duration::from_secs(1),
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut refreshing: Option<tokio::task::JoinHandle<Vec<Route>>> = None;
        loop {
            tokio::select! {
                _ = tick.tick(), if refreshing.is_none() => {
                    let prev = routes.clone();
                    refreshing = Some(tokio::task::spawn_blocking(move || update(&prev)));
                }
                done = async { refreshing.as_mut().unwrap().await }, if refreshing.is_some() => {
                    refreshing = None;
                    if let Ok(next) = done {
                        routes = next;
                        let next_ips: Vec<Ipv4Addr> =
                            routes.iter().map(|r| r.ip).collect();
                        tx.send_if_modified(|current| {
                            if *current == next_ips {
                                false
                            } else {
                                *current = next_ips;
                                true
                            }
                        });
                    }
                }
                Some(_) = jobs.join_next(), if !jobs.is_empty() => {}
                result = listener.accept() => {
                    let socket = match result {
                        Ok((socket, _)) => socket,
                        Err(err) => {
                            log::warn!("Torrent relay accept error (retrying): {err}");
                            sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    if jobs.len() >= 1024 {continue}
                    let auth = password.clone();
                    let enabled = rx.clone();
                    let order = schedule(&mut routes);
                    jobs.spawn(async move {
                        if let Err(err) = serve(socket, &auth, order, enabled).await {
                            let expected = matches!(
                                err.kind(),
                                io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionAborted
                                    | io::ErrorKind::BrokenPipe
                                    | io::ErrorKind::UnexpectedEof
                                    | io::ErrorKind::TimedOut
                            );
                            if expected {
                                log::debug!("Torrent relay connection closed: {err}");
                            } else {
                                log::warn!("Torrent relay connection ended: {err}");
                            }
                        }
                    });
                }
            }
        }
    });
    Ok(Relay { url, task })
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max = a.len().max(b.len());
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as usize;
    }
    diff == 0
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

async fn field(s: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = vec![0; s.read_u8().await? as usize];
    s.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn handshake(s: &mut TcpStream, password: &str) -> io::Result<SocketAddr> {
    if s.read_u8().await? != 5 || !field(s).await?.contains(&2) {
        s.write_all(&[5, 255]).await?;
        return Err(invalid());
    }
    s.write_all(&[5, 2]).await?;
    let version = s.read_u8().await?;
    let user = field(s).await?;
    let pass = field(s).await?;
    if version != 1 || user != SOCKS_USER.as_bytes() || !ct_eq(&pass, password.as_bytes()) {
        s.write_all(&[1, 1]).await?;
        return Err(invalid());
    }
    s.write_all(&[1, 0]).await?;
    let mut header = [0; 4];
    s.read_exact(&mut header).await?;
    if header[..3] != [5, 1, 0] {
        return Err(invalid());
    }
    let ip = match header[3] {
        1 => Ipv4Addr::from(s.read_u32().await?),
        3 => {
            let host = String::from_utf8(field(s).await?).map_err(|_| invalid())?;
            tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .find_map(|a| match a {
                    SocketAddr::V4(v) => Some(*v.ip()),
                    _ => None,
                })
                .ok_or_else(invalid)?
        }
        _ => {
            let _ = s.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await;
            return Err(invalid());
        }
    };
    Ok((ip, s.read_u16().await?).into())
}

async fn connect(dest: SocketAddr, routes: Vec<Route>) -> io::Result<(TcpStream, Route)> {
    let mut attempts = FuturesUnordered::new();
    for (index, route) in routes.into_iter().enumerate() {
        attempts.push(async move {
            if index > 0 {
                sleep(Duration::from_millis(500 + index as u64 * 60)).await;
            }
            let socket = TcpSocket::new_v4()?;
            if !route.ip.is_unspecified() {
                socket.bind((route.ip, 0).into())?;
            }
            let stream = socket.connect(dest).await?;
            Ok::<_, io::Error>((stream, route))
        });
    }
    while let Some(result) = attempts.next().await {
        if result.is_ok() {
            return result;
        }
    }
    Err(io::ErrorKind::NetworkUnreachable.into())
}

async fn serve(
    mut local: TcpStream,
    password: &str,
    routes: Vec<Route>,
    mut enabled: watch::Receiver<Vec<Ipv4Addr>>,
) -> io::Result<()> {
    let dest = timeout(Duration::from_secs(5), handshake(&mut local, password)).await??;
    let Ok(Ok((mut peer, route))) = timeout(Duration::from_secs(8), connect(dest, routes)).await
    else {
        return local.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await;
    };
    if !enabled.borrow().contains(&route.ip) {
        return Err(io::ErrorKind::NetworkUnreachable.into());
    }
    local.set_nodelay(true)?;
    peer.set_nodelay(true)?;
    local.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let (mut from_app, mut to_app) = local.split();
    let (mut from_peer, mut to_peer) = peer.split();
    let download = async {
        let mut buf = vec![0; 32 * 1024];
        loop {
            let n = from_peer.read(&mut buf).await?;
            if n == 0 {
                return to_app.shutdown().await;
            }
            to_app.write_all(&buf[..n]).await?;
            route.received.fetch_add(n as u64, Relaxed);
        }
    };
    let upload = async {
        let mut buf = vec![0; 32 * 1024];
        loop {
            let n = from_app.read(&mut buf).await?;
            if n == 0 {
                return to_peer.shutdown().await;
            }
            to_peer.write_all(&buf[..n]).await?;
        }
    };
    tokio::select! {
        _ = enabled.wait_for(|ips| !ips.contains(&route.ip)) => Ok(()),
        result = async {tokio::try_join!(download,upload)} => result.map(|_|()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_socks::tcp::Socks5Stream;

    fn route(ip: Ipv4Addr, rate: u64) -> Route {
        Route {
            ip,
            rate,
            received: Default::default(),
            credit: 0,
            tried: false,
        }
    }

    #[test]
    fn distributes_peers_even_when_capacity_differs() {
        let mut paths = [
            route(Ipv4Addr::LOCALHOST, 100),
            route(Ipv4Addr::new(127, 0, 0, 2), 1),
        ];
        assert_ne!(schedule(&mut paths)[0].ip, schedule(&mut paths)[0].ip);
        let fast = (0..90)
            .filter(|_| schedule(&mut paths)[0].ip == Ipv4Addr::LOCALHOST)
            .count();
        assert_eq!(fast, 80);
        paths[1].rate = 100;
        let equal = (0..90)
            .filter(|_| schedule(&mut paths)[0].ip == Ipv4Addr::LOCALHOST)
            .count();
        assert_eq!(equal, 45);
        assert!(schedule(&mut []).is_empty());
    }

    #[tokio::test]
    async fn socks_binds_fails_over_and_disconnects() {
        timeout(Duration::from_secs(6), async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let peer = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let dest = peer.local_addr().unwrap();
            let source = Ipv4Addr::new(127, 0, 0, 2);
            let (tx, rx) = watch::channel(vec![source]);
            let path = route(source, 1);
            let bytes = path.received.clone();
            let relay = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                serve(
                    socket,
                    "test",
                    vec![route(Ipv4Addr::BROADCAST, 1), path],
                    rx,
                )
                .await
            });
            let mut client = Socks5Stream::connect_with_password(addr, dest, SOCKS_USER, "test")
                .await
                .unwrap();
            let (mut remote, from) = peer.accept().await.unwrap();
            assert_eq!(from.ip(), source);
            client.write_all(b"hello").await.unwrap();
            let mut buf = [0; 5];
            remote.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"hello");
            remote.write_all(b"world").await.unwrap();
            client.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"world");
            tx.send_replace(vec![]);
            relay.await.unwrap().unwrap();
            assert_eq!(bytes.load(Relaxed), 5);
            assert_eq!(remote.read(&mut buf).await.unwrap(), 0);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn rejects_invalid_credentials_and_empty_routes() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        for password in ["wrong", "test"] {
            let (_tx, rx) = watch::channel(vec![]);
            let server = async {
                let (socket, _) = listener.accept().await.unwrap();
                serve(socket, "test", vec![], rx).await
            };
            let (_, result) = tokio::join!(
                server,
                Socks5Stream::connect_with_password(addr, addr, SOCKS_USER, password)
            );
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn one_torrent_uses_two_source_addresses() {
        use librqbit::{AddTorrent, AddTorrentOptions, ConnectionOptions, Session, SessionOptions};
        let relay = start_with(|_| {
            vec![
                route(Ipv4Addr::LOCALHOST, 1),
                route(Ipv4Addr::new(127, 0, 0, 2), 1),
            ]
        })
        .await
        .unwrap();
        let a = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let b = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ipv4_only: true,
            connect: Some(ConnectionOptions {
                proxy_url: Some(relay.url.clone()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let session = Session::new_with_opts(std::env::temp_dir(), opts)
            .await
            .unwrap();
        let (a_addr, b_addr) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let worker = tokio::spawn(async move {
            session
                .add_torrent(
                    AddTorrent::from_url(
                        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
                    ),
                    Some(AddTorrentOptions {
                        initial_peers: Some(vec![a_addr, b_addr]),
                        ..Default::default()
                    }),
                )
                .await
        });
        let check = async |listener: TcpListener| {
            let (mut conn, addr) = listener.accept().await.unwrap();
            let mut handshake = [0; 20];
            conn.read_exact(&mut handshake).await.unwrap();
            assert_eq!(&handshake[1..], b"BitTorrent protocol");
            addr.ip()
        };
        let (x, y) = timeout(Duration::from_secs(8), async {
            tokio::join!(check(a), check(b))
        })
        .await
        .unwrap();
        assert_ne!(x, y);
        worker.abort();
    }
}
