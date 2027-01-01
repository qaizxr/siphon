use serde::Serialize;
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub ip: String,
    pub prefix: u8,
    pub speed: u64,
    pub speed_label: String,
    pub kind: String,
    pub broadcast: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterThroughput {
    pub id: String,
    pub name: String,
    pub ip: String,
    pub kind: String,
    pub rx_bps: u64,
    pub tx_bps: u64,
}

#[derive(Clone)]
struct AdapterEntry {
    adapter: Adapter,
    luid: u64,
}

impl Adapter {
    pub fn format_speed(speed: u64) -> String {
        match speed {
            0 | u64::MAX => "Unknown".to_string(),
            n if n >= 1_000_000_000 && n % 1_000_000_000 == 0 => {
                format!("{} Gbps", n / 1_000_000_000)
            }
            n if n >= 1_000_000_000 => format!("{:.1} Gbps", n as f64 / 1e9),
            n if n >= 1_000_000 => format!("{} Mbps", n / 1_000_000),
            n => format!("{} Kbps", n / 1_000),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{mem::size_of, ptr::null};
    use windows_sys::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS},
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };

    unsafe fn pwstr_to_string(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0;
        unsafe {
            // Bound the scan: never trust the OS to NUL-terminate.
            while len < 512 && *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        }
    }

    const VIRTUAL_TOKENS: &[&str] = &[
        "vethernet",
        "vmware",
        "virtualbox",
        "loopback",
        "tailscale",
        "wireguard",
        "zerotier",
        "wintun",
        "tap-windows",
        "hyper-v",
        "wsl",
        "docker",
        "nordlynx",
        "hamachi",
        "wi-fi direct",
        "hosted network",
        "bluetooth",
        "teredo",
        "isatap",
    ];

    pub fn list() -> Result<Vec<AdapterEntry>, String> {
        let mut result = vec![];
        let mut size = 16384u32;
        let mut buffer: Vec<u64> = vec![];
        unsafe {
            let mut attempts = 0;
            loop {
                attempts += 1;
                if attempts > 8 {
                    return Err("Windows adapter table kept resizing".to_string());
                }
                buffer.resize((size as usize).div_ceil(8), 0);
                match GetAdaptersAddresses(
                    AF_INET as u32,
                    GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                    null(),
                    buffer.as_mut_ptr().cast(),
                    &mut size,
                ) {
                    ERROR_SUCCESS => break,
                    ERROR_BUFFER_OVERFLOW => {
                        if size == 0 {
                            return Ok(result);
                        }
                        continue;
                    }
                    ERROR_NO_DATA => return Ok(result),
                    n => {
                        return Err(std::io::Error::from_raw_os_error(n as i32).to_string());
                    }
                }
            }
            if (size as usize) < size_of::<IP_ADAPTER_ADDRESSES_LH>()
                || buffer.len() * size_of::<u64>() < size_of::<IP_ADAPTER_ADDRESSES_LH>()
            {
                return Ok(result);
            }
            let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            while let Some(adapter) = next.as_ref() {
                next = adapter.Next;
                if adapter.OperStatus != IfOperStatusUp
                    || !matches!(
                        adapter.IfType,
                        IF_TYPE_ETHERNET_CSMACD
                            | IF_TYPE_IEEE80211
                            | IF_TYPE_WWANPP
                            | IF_TYPE_WWANPP2
                    )
                {
                    continue;
                }
                let name = pwstr_to_string(adapter.FriendlyName);
                let description = pwstr_to_string(adapter.Description).to_lowercase();
                let lower_name = name.to_lowercase();
                if VIRTUAL_TOKENS
                    .iter()
                    .any(|s| lower_name.contains(s) || description.contains(s))
                {
                    continue;
                }
                let kind = if adapter.IfType == IF_TYPE_IEEE80211 {
                    "wifi"
                } else if matches!(adapter.IfType, IF_TYPE_WWANPP | IF_TYPE_WWANPP2)
                    || [
                        "rndis",
                        "remote ndis",
                        "mobile broadband",
                        "iphone",
                        "tethering",
                    ]
                    .iter()
                    .any(|word| description.contains(word))
                {
                    "mobile"
                } else if ["thunderbolt", "usb4", "usb 4"]
                    .iter()
                    .any(|tok| description.contains(tok) || lower_name.contains(tok))
                {
                    "thunderbolt"
                } else {
                    "ethernet"
                };
                let speed = if adapter.ReceiveLinkSpeed == u64::MAX {
                    0
                } else {
                    adapter.ReceiveLinkSpeed
                };
                let luid = adapter.Luid.Value;
                let mut addr = adapter.FirstUnicastAddress;
                while let Some(entry) = addr.as_ref() {
                    addr = entry.Next;
                    if entry.Address.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                        || entry.Address.lpSockaddr.is_null()
                    {
                        continue;
                    }
                    let sock =
                        std::ptr::read_unaligned(entry.Address.lpSockaddr.cast::<SOCKADDR_IN>());
                    if sock.sin_family != AF_INET {
                        continue;
                    }
                    let ip = Ipv4Addr::from(sock.sin_addr.S_un.S_addr.to_ne_bytes());
                    if ip.is_loopback()
                        || ip.is_unspecified()
                        || (kind == "wifi" && ip.is_link_local())
                        || entry.OnLinkPrefixLength == 0
                        || entry.OnLinkPrefixLength > 32
                    {
                        continue;
                    }
                    let mask = !u32::MAX
                        .checked_shr(entry.OnLinkPrefixLength as u32)
                        .unwrap_or(0);
                    let broadcast = Ipv4Addr::from(u32::from(ip) | !mask).to_string();
                    let id = if luid != 0 {
                        format!("luid:{luid:016x}")
                    } else {
                        format!("{name}|{ip}")
                    };
                    result.push(AdapterEntry {
                        adapter: Adapter {
                            id,
                            name: name.clone(),
                            ip: ip.to_string(),
                            prefix: entry.OnLinkPrefixLength,
                            speed,
                            speed_label: Adapter::format_speed(speed),
                            kind: kind.to_string(),
                            broadcast,
                        },
                        luid,
                    });
                }
            }
        }
        result.sort_by_key(|entry| {
            let a = &entry.adapter;
            (
                a.kind != "ethernet",
                a.kind == "wifi",
                std::cmp::Reverse(a.speed),
            )
        });
        // Drop duplicate IPs (some adapters expose the same address twice).
        let mut seen = std::collections::HashSet::new();
        result.retain(|entry| seen.insert(entry.adapter.ip.clone()));
        Ok(result)
    }

    pub fn read_counters(entries: &[AdapterEntry]) -> HashMap<u64, (u64, u64)> {
        let mut counters = HashMap::with_capacity(entries.len());
        for entry in entries {
            if entry.luid == 0 {
                continue;
            }
            let mut row: MIB_IF_ROW2 = Default::default();
            row.InterfaceLuid.Value = entry.luid;
            if unsafe { GetIfEntry2(&mut row) } == ERROR_SUCCESS {
                counters.insert(entry.luid, (row.InOctets, row.OutOctets));
            }
        }
        counters
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn list() -> Result<Vec<AdapterEntry>, String> {
        // Network adapter enumeration is implemented for Windows. Other targets
        // still work with the system default route.
        Ok(vec![])
    }

    pub fn read_counters(_entries: &[AdapterEntry]) -> HashMap<u64, (u64, u64)> {
        HashMap::new()
    }
}

static CACHE: Mutex<Option<(Instant, Vec<AdapterEntry>)>> = Mutex::new(None);
type CounterSnapshot = (Instant, HashMap<u64, (u64, u64)>, HashMap<u64, (u64, u64)>);
static PREV_COUNTERS: Mutex<Option<CounterSnapshot>> = Mutex::new(None);

/// Returns whether `adapter` matches any entry in `disabled` (supporting both
/// current LUID-based IDs and legacy `"name|ip"` or raw IP entries).
pub fn is_disabled(adapter: &Adapter, disabled: &[String]) -> bool {
    if disabled.is_empty() {
        return false;
    }
    disabled.iter().any(|key| {
        key == &adapter.id
            || key == &adapter.ip
            || key
                .strip_prefix(adapter.name.as_str())
                .and_then(|rest| rest.strip_prefix('|'))
                .is_some_and(|ip| ip == adapter.ip)
    })
}

pub fn invalidate_cache() {
    if let Ok(mut guard) = CACHE.lock() {
        *guard = None;
    }
}

fn list_entries(bypass_cache: bool) -> Result<Vec<AdapterEntry>, String> {
    // Enumeration runs on hot paths (every discovery datagram, every download
    // launch); a 2-second cache keeps results fresh enough for the UI.
    if !bypass_cache
        && let Ok(guard) = CACHE.lock()
        && let Some((at, items)) = guard.as_ref()
        && at.elapsed() < Duration::from_secs(2)
    {
        return Ok(items.clone());
    }
    let items = platform::list()?;
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((Instant::now(), items.clone()));
    }
    Ok(items)
}

pub fn list() -> Result<Vec<Adapter>, String> {
    Ok(list_entries(false)?
        .into_iter()
        .map(|entry| entry.adapter)
        .collect())
}

pub fn refresh() -> Result<Vec<Adapter>, String> {
    let adapters = list_entries(true)?
        .into_iter()
        .map(|entry| entry.adapter)
        .collect();
    crate::events::emit("adapters-updated", ());
    Ok(adapters)
}

pub fn throughput() -> Result<Vec<AdapterThroughput>, String> {
    let entries = list_entries(false)?;
    let now = Instant::now();
    let current = platform::read_counters(&entries);

    let rates: HashMap<u64, (u64, u64)> = {
        let mut guard = PREV_COUNTERS.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            None => {
                *guard = Some((now, current.clone(), HashMap::new()));
                HashMap::new()
            }
            Some((prev_at, prev_map, last_rates)) => {
                let elapsed = now.saturating_duration_since(*prev_at);
                if elapsed >= Duration::from_millis(100) {
                    let secs = elapsed.as_secs_f64();
                    let mut next_rates = HashMap::with_capacity(current.len());
                    for (&luid, &(cur_in, cur_out)) in &current {
                        if let Some(&(prev_in, prev_out)) = prev_map.get(&luid) {
                            let rx = (cur_in.saturating_sub(prev_in) as f64 / secs).round() as u64;
                            let tx =
                                (cur_out.saturating_sub(prev_out) as f64 / secs).round() as u64;
                            next_rates.insert(luid, (rx, tx));
                        }
                    }
                    *prev_at = now;
                    *prev_map = current;
                    *last_rates = next_rates.clone();
                    next_rates
                } else {
                    last_rates.clone()
                }
            }
        }
    };

    let mut attributed_luids = std::collections::HashSet::with_capacity(entries.len());
    let mut results = Vec::with_capacity(entries.len());
    for entry in entries {
        let first_for_luid = entry.luid != 0 && attributed_luids.insert(entry.luid);
        let (rx_bps, tx_bps) = if first_for_luid {
            rates.get(&entry.luid).copied().unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        results.push(AdapterThroughput {
            id: entry.adapter.id,
            name: entry.adapter.name,
            ip: entry.adapter.ip,
            kind: entry.adapter.kind,
            rx_bps,
            tx_bps,
        });
    }
    Ok(results)
}

pub fn find_by_ids(ids: &[String]) -> Vec<Adapter> {
    let all = list().unwrap_or_default();
    all.into_iter()
        .filter(|adapter| is_disabled(adapter, ids))
        .collect()
}
