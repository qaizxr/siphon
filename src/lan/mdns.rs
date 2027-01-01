//! RFC 6762 (mDNS) and RFC 6763 (DNS-SD) peer discovery alongside UDP broadcast.
//!
//! Advertises `_siphon._tcp.local.` over IPv4 multicast (`224.0.0.251:5353`)
//! with device name, transfer port, and instance ID in SRV + TXT records,
//! responds to DNS-SD queries (with RFC 6762 Known-Answer Suppression),
//! browses for remote Siphon instances with exponential query backoff, and
//! sends TTL=0 goodbye packets when adapters are disabled or Siphon shuts down.

use super::{
    LanState,
    discovery::{
        discovery_id, is_blocked_by_disabled_adapters, prune_stale_peers, record_discovered_peer,
        remove_discovered_peer,
    },
    sanitize_peer_name,
};
use crate::{adapters, events, prefs};
use socket2::{Domain, Protocol, SockAddr, SockRef, Socket, Type};
use std::{
    collections::{HashMap, HashSet},
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::watch};

pub(super) const MDNS_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub(super) const MDNS_PORT: u16 = 5353;
pub(super) const SERVICE_TYPE: &str = "_siphon._tcp.local";

const MDNS_TTL_SECS: u32 = 120;
const MDNS_LEGACY_TTL_SECS: u32 = 10;
const MDNS_ANNOUNCE_INTERVAL: Duration = Duration::from_secs(5);
const MDNS_QUERY_INITIAL_INTERVAL: Duration = Duration::from_secs(1);
const MDNS_QUERY_MAX_INTERVAL: Duration = Duration::from_secs(60);
const MDNS_RESPONSE_COOLDOWN: Duration = Duration::from_secs(1);
const MDNS_QU_RECENT_MULTICAST: Duration = Duration::from_secs((MDNS_TTL_SECS / 4) as u64);
const MAX_REPLY_TRACKED: usize = 512;
const MAX_KNOWN_ANSWERS: usize = 32;

const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_PTR: u16 = 12;
const DNS_TYPE_TXT: u16 = 16;
const DNS_TYPE_SRV: u16 = 33;
const DNS_TYPE_ANY: u16 = 255;

const DNS_CLASS_IN: u16 = 1;
const DNS_CLASS_FLUSH: u16 = 0x8000;
const DNS_CLASS_UNICAST: u16 = 0x8000;
const DNS_FLAG_RESPONSE_AA: u16 = 0x8400;

const MAX_DNS_RECORDS: usize = 128;
const MAX_DNS_NAME_LEN: usize = 255;
const MAX_DNS_JUMPS: usize = 32;
const MAX_PARTIAL_CACHE: usize = 128;
const PARTIAL_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ServiceAnnouncement {
    pub instance_id: String,
    pub device_name: String,
    pub port: u16,
    pub ip: Option<Ipv4Addr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MdnsQuestion {
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
    pub unicast_response: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RData {
    Ptr(String),
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: String,
    },
    Txt(Vec<(String, Option<String>)>),
    A(Ipv4Addr),
    Other(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MdnsRecord {
    pub name: String,
    pub rtype: u16,
    pub rclass: u16,
    pub cache_flush: bool,
    pub ttl: u32,
    pub rdata: RData,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MdnsPacket {
    pub id: u16,
    pub is_response: bool,
    pub questions: Vec<MdnsQuestion>,
    pub answers: Vec<MdnsRecord>,
    pub authorities: Vec<MdnsRecord>,
    pub additionals: Vec<MdnsRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MdnsPeer {
    pub instance_id: Option<String>,
    pub name: String,
    pub port: u16,
    pub ip: Ipv4Addr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MdnsEvent {
    Announce(MdnsPeer),
    Goodbye {
        instance_id: Option<String>,
        ip: Option<Ipv4Addr>,
    },
}

#[derive(Clone, Debug, Default)]
struct CachedService {
    srv_port: Option<u16>,
    target: Option<String>,
    txt_id: Option<String>,
    txt_name: Option<String>,
    txt_port: Option<u16>,
    ptr_ttl: Option<u32>,
    ptr_seen_at: Option<Instant>,
    updated_at: Option<Instant>,
}

#[derive(Clone, Debug)]
struct CachedHost {
    ips: Vec<Ipv4Addr>,
    updated_at: Instant,
}

#[derive(Default)]
pub(super) struct MdnsCache {
    services: HashMap<String, CachedService>,
    hosts: HashMap<String, CachedHost>,
}

impl MdnsCache {
    fn prune(&mut self, now: Instant) {
        self.services.retain(|_, svc| {
            svc.updated_at
                .is_some_and(|at| now.duration_since(at) < PARTIAL_CACHE_TTL)
        });
        self.hosts
            .retain(|_, host| now.duration_since(host.updated_at) < PARTIAL_CACHE_TTL);
    }

    fn ensure_service_capacity(&mut self, key: &str, now: Instant) -> bool {
        if self.services.contains_key(key) {
            return true;
        }
        if self.services.len() >= MAX_PARTIAL_CACHE {
            self.prune(now);
        }
        self.services.len() < MAX_PARTIAL_CACHE
    }

    fn ensure_host_capacity(&mut self, key: &str, now: Instant) -> bool {
        if self.hosts.contains_key(key) {
            return true;
        }
        if self.hosts.len() >= MAX_PARTIAL_CACHE {
            self.prune(now);
        }
        self.hosts.len() < MAX_PARTIAL_CACHE
    }

    /// Returns PTR known-answer pairs `(service_name, remaining_ttl)` eligible
    /// for RFC 6762 §7.1 Known-Answer Suppression (remaining TTL >= original/2).
    fn known_ptr_answers(&self, now: Instant, local_service_name: &str) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        for (svc_name, svc) in &self.services {
            if svc_name == local_service_name {
                continue;
            }
            let (Some(orig_ttl), Some(seen_at)) = (svc.ptr_ttl, svc.ptr_seen_at) else {
                continue;
            };
            if orig_ttl == 0 {
                continue;
            }
            let elapsed = now.duration_since(seen_at).as_secs();
            let remaining = u64::from(orig_ttl).saturating_sub(elapsed) as u32;
            if remaining >= orig_ttl / 2 && remaining > 0 {
                out.push((svc_name.clone(), remaining));
                if out.len() >= MAX_KNOWN_ANSWERS {
                    break;
                }
            }
        }
        out
    }
}

fn sanitize_dns_label(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch.to_ascii_lowercase());
        }
        if out.len() >= 56 {
            break;
        }
    }
    if out.is_empty() {
        "instance".to_string()
    } else {
        out
    }
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    debug_assert!(prefix.is_ascii());
    let bytes = s.as_bytes();
    let plen = prefix.len();
    if bytes.len() >= plen && bytes[..plen].eq_ignore_ascii_case(prefix.as_bytes()) {
        // Safe: `prefix` is ASCII and matched byte-for-byte, so `plen` is on a UTF-8 char boundary.
        Some(&s[plen..])
    } else {
        None
    }
}

pub(super) fn service_instance_name(instance_id: &str) -> String {
    format!("siphon-{}.{SERVICE_TYPE}", sanitize_dns_label(instance_id))
}

pub(super) fn target_host_name(instance_id: &str) -> String {
    format!("siphon-{}.local", sanitize_dns_label(instance_id))
}

fn normalize_dns_name(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn is_siphon_service_name(name: &str) -> bool {
    let lower = normalize_dns_name(name);
    let suffix = format!(".{SERVICE_TYPE}");
    lower.len() > suffix.len() && lower.ends_with(&suffix)
}

fn first_label(name: &str) -> &str {
    name.split('.').next().unwrap_or("")
}

pub(super) fn extract_instance_id_from_service_name(name: &str) -> Option<String> {
    if !is_siphon_service_name(name) {
        return None;
    }
    let label = first_label(name);
    strip_ascii_prefix_ignore_case(label, "siphon-")
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn write_dns_name(out: &mut Vec<u8>, name: &str) -> bool {
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() {
        out.push(0);
        return true;
    }
    let start_len = out.len();
    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            out.truncate(start_len);
            return false;
        }
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
    }
    out.push(0);
    if out.len() - start_len > MAX_DNS_NAME_LEN {
        out.truncate(start_len);
        return false;
    }
    true
}

fn read_dns_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut offset = start;
    let mut next_offset = None;
    let mut jumps = 0usize;
    let mut wire_len = 0usize;

    loop {
        let len_byte = *packet.get(offset)?;
        if len_byte == 0 {
            wire_len += 1;
            if wire_len > MAX_DNS_NAME_LEN {
                return None;
            }
            let end = next_offset.unwrap_or(offset + 1);
            return Some((labels.join("."), end));
        }
        match len_byte & 0xC0 {
            0xC0 => {
                // RFC 1035 §4.1.4 compression pointer.
                jumps += 1;
                if jumps > MAX_DNS_JUMPS {
                    return None;
                }
                let second = *packet.get(offset + 1)?;
                let ptr = (((len_byte & 0x3F) as usize) << 8) | (second as usize);
                if ptr >= packet.len() {
                    return None;
                }
                if next_offset.is_none() {
                    next_offset = Some(offset + 2);
                }
                offset = ptr;
            }
            0x00 => {
                let label_len = len_byte as usize;
                wire_len += 1 + label_len;
                if wire_len > MAX_DNS_NAME_LEN {
                    return None;
                }
                let label_start = offset + 1;
                let label_end = label_start.checked_add(label_len)?;
                let slice = packet.get(label_start..label_end)?;
                labels.push(String::from_utf8_lossy(slice).into_owned());
                offset = label_end;
            }
            _ => return None,
        }
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn encode_txt_entries(entries: &[String]) -> Vec<u8> {
    if entries.is_empty() {
        return vec![0];
    }
    let mut out = Vec::new();
    for entry in entries {
        let truncated = truncate_utf8_bytes(entry, 255);
        let bytes = truncated.as_bytes();
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
    }
    out
}

fn decode_txt_entries(data: &[u8]) -> Option<Vec<(String, Option<String>)>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let len = data[offset] as usize;
        offset += 1;
        let end = offset.checked_add(len)?;
        if end > data.len() {
            return None;
        }
        if len > 0 {
            let slice = &data[offset..end];
            if let Some(eq) = slice.iter().position(|&b| b == b'=') {
                let key = String::from_utf8_lossy(&slice[..eq]).into_owned();
                let val = String::from_utf8_lossy(&slice[eq + 1..]).into_owned();
                out.push((key, Some(val)));
            } else {
                let key = String::from_utf8_lossy(slice).into_owned();
                out.push((key, None));
            }
        }
        offset = end;
    }
    Some(out)
}

fn write_rr(
    out: &mut Vec<u8>,
    name: &str,
    rtype: u16,
    cache_flush: bool,
    ttl: u32,
    rdata: &[u8],
) -> bool {
    let Ok(rdlen) = u16::try_from(rdata.len()) else {
        return false;
    };
    let start = out.len();
    if !write_dns_name(out, name) {
        out.truncate(start);
        return false;
    }
    let rclass = if cache_flush {
        DNS_CLASS_IN | DNS_CLASS_FLUSH
    } else {
        DNS_CLASS_IN
    };
    out.extend_from_slice(&rtype.to_be_bytes());
    out.extend_from_slice(&rclass.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&rdlen.to_be_bytes());
    out.extend_from_slice(rdata);
    true
}

pub(super) fn build_query(questions: &[(&str, u16)], unicast: bool) -> Vec<u8> {
    build_query_with_known_answers(questions, unicast, &[])
}

pub(super) fn build_query_with_known_answers(
    questions: &[(&str, u16)],
    unicast: bool,
    known_ptr_answers: &[(String, u32)],
) -> Vec<u8> {
    let mut qdcount = 0u16;
    let mut q_body = Vec::new();
    let qclass = if unicast {
        DNS_CLASS_IN | DNS_CLASS_UNICAST
    } else {
        DNS_CLASS_IN
    };
    for &(name, qtype) in questions {
        let start = q_body.len();
        if write_dns_name(&mut q_body, name) {
            q_body.extend_from_slice(&qtype.to_be_bytes());
            q_body.extend_from_slice(&qclass.to_be_bytes());
            qdcount = qdcount.saturating_add(1);
        } else {
            q_body.truncate(start);
        }
    }

    let mut ancount = 0u16;
    let mut a_body = Vec::new();
    for (target, ttl) in known_ptr_answers.iter().take(MAX_KNOWN_ANSWERS) {
        let mut rdata = Vec::new();
        if write_dns_name(&mut rdata, target)
            && write_rr(&mut a_body, SERVICE_TYPE, DNS_TYPE_PTR, false, *ttl, &rdata)
        {
            ancount = ancount.saturating_add(1);
        }
    }

    let mut packet = Vec::with_capacity(12 + q_body.len() + a_body.len());
    packet.extend_from_slice(&0u16.to_be_bytes()); // id
    packet.extend_from_slice(&0u16.to_be_bytes()); // flags (standard query)
    packet.extend_from_slice(&qdcount.to_be_bytes());
    packet.extend_from_slice(&ancount.to_be_bytes());
    packet.extend_from_slice(&0u16.to_be_bytes()); // nscount
    packet.extend_from_slice(&0u16.to_be_bytes()); // arcount
    packet.extend_from_slice(&q_body);
    packet.extend_from_slice(&a_body);
    packet
}

pub(super) fn build_ptr_query(unicast: bool, known_ptr_answers: &[(String, u32)]) -> Vec<u8> {
    build_query_with_known_answers(&[(SERVICE_TYPE, DNS_TYPE_PTR)], unicast, known_ptr_answers)
}

pub(super) fn build_service_response(
    ann: &ServiceAnnouncement,
    ttl: u32,
    query_id: u16,
    legacy_questions: Option<&[MdnsQuestion]>,
) -> Vec<u8> {
    let legacy_unicast = legacy_questions.is_some();
    let effective_ttl = if legacy_unicast {
        ttl.min(MDNS_LEGACY_TTL_SECS)
    } else {
        ttl
    };
    let unique_flush = !legacy_unicast && effective_ttl > 0;

    let instance_name = service_instance_name(&ann.instance_id);
    let host_name = target_host_name(&ann.instance_id);
    let clean_name = sanitize_peer_name(&ann.device_name, "Windows PC");
    let txt_name = format!("name={}", truncate_utf8_bytes(&clean_name, 250));
    let txt_entries = vec![
        "v=1".to_string(),
        format!("id={}", ann.instance_id),
        txt_name,
        format!("port={}", ann.port),
    ];

    let mut q_body = Vec::new();
    let mut qdcount = 0u16;
    if let Some(questions) = legacy_questions {
        for q in questions {
            let start = q_body.len();
            if write_dns_name(&mut q_body, &q.name) {
                let raw_class = if q.unicast_response {
                    q.qclass | DNS_CLASS_UNICAST
                } else {
                    q.qclass
                };
                q_body.extend_from_slice(&q.qtype.to_be_bytes());
                q_body.extend_from_slice(&raw_class.to_be_bytes());
                qdcount = qdcount.saturating_add(1);
            } else {
                q_body.truncate(start);
            }
        }
    }

    let mut a_body = Vec::new();
    let mut ancount = 0u16;

    // 1. PTR: _siphon._tcp.local -> siphon-<id>._siphon._tcp.local (shared, never cache-flush)
    let mut ptr_rdata = Vec::new();
    if write_dns_name(&mut ptr_rdata, &instance_name)
        && write_rr(
            &mut a_body,
            SERVICE_TYPE,
            DNS_TYPE_PTR,
            false,
            effective_ttl,
            &ptr_rdata,
        )
    {
        ancount += 1;
    }

    // 2. SRV: siphon-<id>._siphon._tcp.local -> 0 0 <port> siphon-<id>.local
    let mut srv_rdata = Vec::new();
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
    srv_rdata.extend_from_slice(&ann.port.to_be_bytes());
    if write_dns_name(&mut srv_rdata, &host_name)
        && write_rr(
            &mut a_body,
            &instance_name,
            DNS_TYPE_SRV,
            unique_flush,
            effective_ttl,
            &srv_rdata,
        )
    {
        ancount += 1;
    }

    // 3. TXT: siphon-<id>._siphon._tcp.local -> v=1, id=..., name=..., port=...
    let txt_rdata = encode_txt_entries(&txt_entries);
    if write_rr(
        &mut a_body,
        &instance_name,
        DNS_TYPE_TXT,
        unique_flush,
        effective_ttl,
        &txt_rdata,
    ) {
        ancount += 1;
    }

    // 4. A: siphon-<id>.local -> <ipv4>
    if let Some(ip) = ann.ip
        && write_rr(
            &mut a_body,
            &host_name,
            DNS_TYPE_A,
            unique_flush,
            effective_ttl,
            &ip.octets(),
        )
    {
        ancount += 1;
    }

    let mut packet = Vec::with_capacity(12 + q_body.len() + a_body.len());
    packet.extend_from_slice(&query_id.to_be_bytes());
    packet.extend_from_slice(&DNS_FLAG_RESPONSE_AA.to_be_bytes());
    packet.extend_from_slice(&qdcount.to_be_bytes());
    packet.extend_from_slice(&ancount.to_be_bytes());
    packet.extend_from_slice(&0u16.to_be_bytes()); // nscount
    packet.extend_from_slice(&0u16.to_be_bytes()); // arcount
    packet.extend_from_slice(&q_body);
    packet.extend_from_slice(&a_body);
    packet
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn parse_rr_section(bytes: &[u8], offset: &mut usize, count: usize) -> Option<Vec<MdnsRecord>> {
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        let (name, after_name) = read_dns_name(bytes, *offset)?;
        let rtype = read_u16(bytes, after_name)?;
        let raw_class = read_u16(bytes, after_name + 2)?;
        let ttl = read_u32(bytes, after_name + 4)?;
        let rdlength = read_u16(bytes, after_name + 8)? as usize;
        let rdata_start = after_name + 10;
        let rdata_end = rdata_start.checked_add(rdlength)?;
        let rdata_slice = bytes.get(rdata_start..rdata_end)?;

        let rdata = match rtype {
            DNS_TYPE_PTR => {
                let (target, end) = read_dns_name(bytes, rdata_start)?;
                if end > rdata_end {
                    return None;
                }
                RData::Ptr(target)
            }
            DNS_TYPE_SRV => {
                if rdlength < 7 {
                    return None;
                }
                let priority = read_u16(bytes, rdata_start)?;
                let weight = read_u16(bytes, rdata_start + 2)?;
                let port = read_u16(bytes, rdata_start + 4)?;
                let (target, end) = read_dns_name(bytes, rdata_start + 6)?;
                if end > rdata_end {
                    return None;
                }
                RData::Srv {
                    priority,
                    weight,
                    port,
                    target,
                }
            }
            DNS_TYPE_TXT => RData::Txt(decode_txt_entries(rdata_slice)?),
            DNS_TYPE_A => {
                if rdlength != 4 {
                    return None;
                }
                RData::A(Ipv4Addr::new(
                    rdata_slice[0],
                    rdata_slice[1],
                    rdata_slice[2],
                    rdata_slice[3],
                ))
            }
            _ => RData::Other(rdata_slice.to_vec()),
        };

        records.push(MdnsRecord {
            name,
            rtype,
            rclass: raw_class & 0x7FFF,
            cache_flush: (raw_class & DNS_CLASS_FLUSH) != 0,
            ttl,
            rdata,
        });
        *offset = rdata_end;
    }
    Some(records)
}

pub(super) fn parse_packet(bytes: &[u8]) -> Option<MdnsPacket> {
    if bytes.len() < 12 {
        return None;
    }
    let id = read_u16(bytes, 0)?;
    let flags = read_u16(bytes, 2)?;
    let qdcount = read_u16(bytes, 4)? as usize;
    let ancount = read_u16(bytes, 6)? as usize;
    let nscount = read_u16(bytes, 8)? as usize;
    let arcount = read_u16(bytes, 10)? as usize;

    if qdcount
        .saturating_add(ancount)
        .saturating_add(nscount)
        .saturating_add(arcount)
        > MAX_DNS_RECORDS
    {
        return None;
    }

    let mut offset = 12usize;
    let mut questions = Vec::with_capacity(qdcount);
    for _ in 0..qdcount {
        let (name, after_name) = read_dns_name(bytes, offset)?;
        let qtype = read_u16(bytes, after_name)?;
        let raw_class = read_u16(bytes, after_name + 2)?;
        questions.push(MdnsQuestion {
            name,
            qtype,
            qclass: raw_class & 0x7FFF,
            unicast_response: (raw_class & DNS_CLASS_UNICAST) != 0,
        });
        offset = after_name + 4;
    }

    let answers = parse_rr_section(bytes, &mut offset, ancount)?;
    let authorities = parse_rr_section(bytes, &mut offset, nscount)?;
    let additionals = parse_rr_section(bytes, &mut offset, arcount)?;

    Some(MdnsPacket {
        id,
        is_response: (flags & 0x8000) != 0,
        questions,
        answers,
        authorities,
        additionals,
    })
}

fn is_valid_unicast_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
}

fn choose_peer_ip(candidates: &[Ipv4Addr], from_ip: Ipv4Addr) -> Option<Ipv4Addr> {
    if is_valid_unicast_ipv4(from_ip) && candidates.contains(&from_ip) {
        return Some(from_ip);
    }
    if let Some(&ip) = candidates.iter().find(|&&ip| is_valid_unicast_ipv4(ip)) {
        return Some(ip);
    }
    is_valid_unicast_ipv4(from_ip).then_some(from_ip)
}

fn default_service_display_name(service_name: &str) -> String {
    let label = first_label(service_name);
    if strip_ascii_prefix_ignore_case(label, "siphon-").is_some_and(|rest| !rest.is_empty()) {
        "Windows PC".to_string()
    } else {
        sanitize_peer_name(label, "Windows PC")
    }
}

pub(super) struct ExtractedResponse {
    pub events: Vec<MdnsEvent>,
    pub follow_up_queries: Vec<(String, u16)>,
}

pub(super) fn extract_response_events(
    packet: &MdnsPacket,
    from_ip: Ipv4Addr,
    cache: &mut MdnsCache,
    now: Instant,
) -> ExtractedResponse {
    if !packet.is_response {
        return ExtractedResponse {
            events: Vec::new(),
            follow_up_queries: Vec::new(),
        };
    }

    cache.prune(now);

    let mut active_services: HashSet<String> = HashSet::new();
    let mut goodbye_services: HashSet<String> = HashSet::new();
    let mut goodbye_txt_ids: HashMap<String, String> = HashMap::new();
    let mut goodbye_targets: HashMap<String, String> = HashMap::new();
    let mut packet_hosts: HashMap<String, Vec<Ipv4Addr>> = HashMap::new();
    let mut goodbye_hosts: HashMap<String, Vec<Ipv4Addr>> = HashMap::new();

    for record in packet.answers.iter().chain(packet.additionals.iter()) {
        if record.rclass != DNS_CLASS_IN {
            continue;
        }
        let rec_name = normalize_dns_name(&record.name);
        match &record.rdata {
            RData::Ptr(target) if rec_name == SERVICE_TYPE => {
                let svc_key = normalize_dns_name(target);
                if !is_siphon_service_name(&svc_key) {
                    continue;
                }
                if record.ttl == 0 {
                    goodbye_services.insert(svc_key);
                } else {
                    if cache.ensure_service_capacity(&svc_key, now) {
                        let entry = cache.services.entry(svc_key.clone()).or_default();
                        entry.ptr_ttl = Some(record.ttl);
                        entry.ptr_seen_at = Some(now);
                        entry.updated_at = Some(now);
                    }
                    active_services.insert(svc_key);
                }
            }
            RData::Srv { port, target, .. } if is_siphon_service_name(&rec_name) => {
                let target_key = normalize_dns_name(target);
                if record.ttl == 0 {
                    goodbye_services.insert(rec_name.clone());
                    if !target_key.is_empty() {
                        goodbye_targets.insert(rec_name, target_key);
                    }
                } else if *port > 0 {
                    if cache.ensure_service_capacity(&rec_name, now) {
                        let entry = cache.services.entry(rec_name.clone()).or_default();
                        entry.srv_port = Some(*port);
                        if !target_key.is_empty() {
                            entry.target = Some(target_key);
                        } else if record.cache_flush {
                            entry.target = None;
                        }
                        entry.updated_at = Some(now);
                    }
                    active_services.insert(rec_name);
                }
            }
            RData::Txt(pairs) if is_siphon_service_name(&rec_name) => {
                let mut txt_id = None;
                let mut txt_name = None;
                let mut txt_port = None;
                for (k, v) in pairs {
                    let Some(val) = v else {
                        continue;
                    };
                    if k.eq_ignore_ascii_case("id") && !val.trim().is_empty() {
                        txt_id = Some(val.trim().to_string());
                    } else if k.eq_ignore_ascii_case("name") && !val.trim().is_empty() {
                        txt_name = Some(val.clone());
                    } else if k.eq_ignore_ascii_case("port")
                        && let Ok(p) = val.trim().parse::<u16>()
                        && p >= 1
                    {
                        txt_port = Some(p);
                    }
                }
                if record.ttl == 0 {
                    goodbye_services.insert(rec_name.clone());
                    if let Some(id) = txt_id {
                        goodbye_txt_ids.insert(rec_name, id);
                    }
                } else {
                    if cache.ensure_service_capacity(&rec_name, now) {
                        let entry = cache.services.entry(rec_name.clone()).or_default();
                        if record.cache_flush {
                            // RFC 6762 §10.2: cache-flush replaces the entire RRset.
                            entry.txt_id = txt_id;
                            entry.txt_name = txt_name;
                            entry.txt_port = txt_port;
                        } else {
                            if txt_id.is_some() {
                                entry.txt_id = txt_id;
                            }
                            if txt_name.is_some() {
                                entry.txt_name = txt_name;
                            }
                            if txt_port.is_some() {
                                entry.txt_port = txt_port;
                            }
                        }
                        entry.updated_at = Some(now);
                    }
                    active_services.insert(rec_name);
                }
            }
            RData::A(ip) => {
                if record.ttl == 0 {
                    goodbye_hosts.entry(rec_name.clone()).or_default().push(*ip);
                    if let Some(host) = cache.hosts.get_mut(&rec_name) {
                        host.ips.retain(|cached_ip| cached_ip != ip);
                        if host.ips.is_empty() {
                            cache.hosts.remove(&rec_name);
                        }
                    }
                } else if is_valid_unicast_ipv4(*ip) {
                    packet_hosts.entry(rec_name.clone()).or_default().push(*ip);
                    if cache.ensure_host_capacity(&rec_name, now) {
                        let host = cache.hosts.entry(rec_name).or_insert_with(|| CachedHost {
                            ips: Vec::new(),
                            updated_at: now,
                        });
                        if record.cache_flush {
                            host.ips.clear();
                        }
                        if !host.ips.contains(ip) && host.ips.len() < 8 {
                            host.ips.push(*ip);
                        }
                        host.updated_at = now;
                    }
                }
            }
            _ => {}
        }
    }

    // If a packet carried only A records (split response), also re-check any
    // cached services pointing at those hosts.
    if !packet_hosts.is_empty() {
        for (svc_name, svc) in &cache.services {
            if let Some(target) = &svc.target
                && packet_hosts.contains_key(target)
                && !goodbye_services.contains(svc_name)
            {
                active_services.insert(svc_name.clone());
            }
        }
    }

    let mut events = Vec::new();
    let mut follow_up_queries = Vec::new();

    for svc_name in &goodbye_services {
        let cached = cache.services.remove(svc_name);
        let target = goodbye_targets
            .get(svc_name)
            .cloned()
            .or_else(|| cached.as_ref().and_then(|c| c.target.clone()));
        let instance_id = goodbye_txt_ids
            .get(svc_name)
            .cloned()
            .or_else(|| cached.as_ref().and_then(|c| c.txt_id.clone()))
            .or_else(|| extract_instance_id_from_service_name(svc_name));

        let goodbye_ip = target
            .as_deref()
            .and_then(|t| goodbye_hosts.get(t))
            .and_then(|ips| choose_peer_ip(ips, from_ip))
            .or_else(|| {
                target
                    .as_deref()
                    .and_then(|t| cache.hosts.get(t))
                    .and_then(|h| choose_peer_ip(&h.ips, from_ip))
            })
            .or_else(|| is_valid_unicast_ipv4(from_ip).then_some(from_ip));

        if instance_id.is_some() || goodbye_ip.is_some() {
            events.push(MdnsEvent::Goodbye {
                instance_id,
                ip: goodbye_ip,
            });
        }
    }

    for svc_name in active_services {
        if goodbye_services.contains(&svc_name) {
            continue;
        }
        let Some(svc) = cache.services.get(&svc_name) else {
            follow_up_queries.push((svc_name.clone(), DNS_TYPE_SRV));
            follow_up_queries.push((svc_name, DNS_TYPE_TXT));
            continue;
        };

        let port = svc.srv_port.or(svc.txt_port);
        let Some(port) = port.filter(|&p| p >= 1) else {
            follow_up_queries.push((svc_name.clone(), DNS_TYPE_SRV));
            follow_up_queries.push((svc_name, DNS_TYPE_TXT));
            continue;
        };

        // Prefer A records carried in this packet; if absent, prefer the live
        // packet source IP so a peer that moved NICs does not reuse a stale cached A record.
        let ip = svc
            .target
            .as_deref()
            .and_then(|target| packet_hosts.get(target))
            .and_then(|ips| choose_peer_ip(ips, from_ip))
            .or_else(|| {
                if is_valid_unicast_ipv4(from_ip) {
                    Some(from_ip)
                } else {
                    svc.target
                        .as_deref()
                        .and_then(|target| cache.hosts.get(target))
                        .and_then(|h| choose_peer_ip(&h.ips, from_ip))
                }
            });

        let Some(ip) = ip else {
            if let Some(target) = &svc.target {
                follow_up_queries.push((target.clone(), DNS_TYPE_A));
            }
            continue;
        };

        let instance_id = svc
            .txt_id
            .clone()
            .or_else(|| extract_instance_id_from_service_name(&svc_name));
        let name = svc
            .txt_name
            .as_deref()
            .map(|raw| sanitize_peer_name(raw, "Windows PC"))
            .unwrap_or_else(|| default_service_display_name(&svc_name));

        events.push(MdnsEvent::Announce(MdnsPeer {
            instance_id,
            name,
            port,
            ip,
        }));
    }

    ExtractedResponse {
        events,
        follow_up_queries,
    }
}

/// Filters out unrelated mDNS traffic before parsing events or loading
/// preferences/adapters for a packet.
fn response_relevant_to_siphon(packet: &MdnsPacket, cache: &MdnsCache) -> bool {
    packet
        .answers
        .iter()
        .chain(packet.additionals.iter())
        .any(|record| {
            if record.rclass != DNS_CLASS_IN {
                return false;
            }
            let rec_name = normalize_dns_name(&record.name);
            match &record.rdata {
                RData::Ptr(target) => rec_name == SERVICE_TYPE && is_siphon_service_name(target),
                RData::Srv { .. } | RData::Txt(_) => is_siphon_service_name(&rec_name),
                RData::A(_) => {
                    cache.hosts.contains_key(&rec_name)
                        || cache
                            .services
                            .values()
                            .any(|svc| svc.target.as_deref() == Some(rec_name.as_str()))
                }
                RData::Other(_) => false,
            }
        })
}

fn question_matches_local(
    q: &MdnsQuestion,
    local_service_name: &str,
    local_host_name: &str,
) -> bool {
    if q.qclass != DNS_CLASS_IN && q.qclass != DNS_TYPE_ANY {
        return false;
    }
    let name = normalize_dns_name(&q.name);
    if name == SERVICE_TYPE && matches!(q.qtype, DNS_TYPE_PTR | DNS_TYPE_ANY) {
        return true;
    }
    if name == local_service_name && matches!(q.qtype, DNS_TYPE_SRV | DNS_TYPE_TXT | DNS_TYPE_ANY) {
        return true;
    }
    if name == local_host_name && matches!(q.qtype, DNS_TYPE_A | DNS_TYPE_ANY) {
        return true;
    }
    false
}

/// RFC 6762 §7.1 Known-Answer Suppression: returns `true` if every matching
/// question is already satisfied by a Known Answer in `packet.answers` with
/// TTL >= half our advertised TTL.
fn is_known_answer_suppressed(
    matching_questions: &[&MdnsQuestion],
    known_answers: &[MdnsRecord],
    local_service_name: &str,
    local_host_name: &str,
    local_port: u16,
    local_ip: Option<Ipv4Addr>,
) -> bool {
    if known_answers.is_empty() || matching_questions.is_empty() {
        return false;
    }
    let min_ttl = MDNS_TTL_SECS / 2;

    let has_ptr = known_answers.iter().any(|r| {
        r.rclass == DNS_CLASS_IN
            && r.ttl >= min_ttl
            && normalize_dns_name(&r.name) == SERVICE_TYPE
            && matches!(&r.rdata, RData::Ptr(t) if normalize_dns_name(t) == local_service_name)
    });
    let has_srv = known_answers.iter().any(|r| {
        r.rclass == DNS_CLASS_IN
            && r.ttl >= min_ttl
            && normalize_dns_name(&r.name) == local_service_name
            && matches!(
                &r.rdata,
                RData::Srv { port, target, .. }
                    if *port == local_port && normalize_dns_name(target) == local_host_name
            )
    });
    let has_a = local_ip.is_none_or(|ip| {
        known_answers.iter().any(|r| {
            r.rclass == DNS_CLASS_IN
                && r.ttl >= min_ttl
                && normalize_dns_name(&r.name) == local_host_name
                && matches!(r.rdata, RData::A(a) if a == ip)
        })
    });

    matching_questions.iter().all(|q| {
        let qname = normalize_dns_name(&q.name);
        if qname == SERVICE_TYPE && q.qtype == DNS_TYPE_PTR {
            has_ptr
        } else if qname == local_service_name && q.qtype == DNS_TYPE_SRV {
            has_srv
        } else if qname == local_host_name && q.qtype == DNS_TYPE_A {
            has_a
        } else {
            // TXT / ANY queries should be answered so device name updates stay fresh.
            false
        }
    })
}

fn next_query_backoff(current: Duration) -> Duration {
    current
        .saturating_mul(2)
        .min(MDNS_QUERY_MAX_INTERVAL)
        .max(MDNS_QUERY_INITIAL_INTERVAL)
}

fn bind_mdns_socket() -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    {
        let _ = sock.set_reuse_port(true);
    }
    sock.bind(&SockAddr::from(SocketAddrV4::new(
        Ipv4Addr::UNSPECIFIED,
        MDNS_PORT,
    )))?;
    sock.set_nonblocking(true)?;
    let _ = sock.set_multicast_ttl_v4(255);
    let _ = sock.set_multicast_loop_v4(true);
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

async fn send_multicast_on(
    socket: &UdpSocket,
    interface: Option<Ipv4Addr>,
    bytes: &[u8],
) -> std::io::Result<()> {
    let iface = interface.unwrap_or(Ipv4Addr::UNSPECIFIED);
    SockRef::from(socket).set_multicast_if_v4(&iface)?;
    socket
        .send_to(bytes, (MDNS_MULTICAST_V4, MDNS_PORT))
        .await
        .map(|_| ())
}

fn enabled_adapter_ips(all_adapters: &[adapters::Adapter], disabled: &[String]) -> Vec<Ipv4Addr> {
    let mut ips = Vec::new();
    for adapter in all_adapters {
        if adapters::is_disabled(adapter, disabled) {
            continue;
        }
        if let Ok(ip) = adapter.ip.parse::<Ipv4Addr>()
            && is_valid_unicast_ipv4(ip)
            && !ips.contains(&ip)
        {
            ips.push(ip);
        }
    }
    ips
}

fn matching_enabled_adapter_ip(
    from_ip: Ipv4Addr,
    all_adapters: &[adapters::Adapter],
    disabled: &[String],
) -> Option<Ipv4Addr> {
    for adapter in all_adapters {
        if adapters::is_disabled(adapter, disabled) {
            continue;
        }
        if let Ok(local) = adapter.ip.parse::<Ipv4Addr>() {
            let mask = !u32::MAX.checked_shr(adapter.prefix as u32).unwrap_or(0);
            if (u32::from(local) & mask) == (u32::from(from_ip) & mask) {
                return Some(local);
            }
        }
    }
    None
}

fn allow_unspecified_fallback(all_adapters: &[adapters::Adapter]) -> bool {
    // Only non-Windows targets lack adapter enumeration; on Windows an empty
    // adapter list means no LAN adapters are currently up.
    cfg!(not(windows)) && all_adapters.is_empty()
}

struct MdnsRuntime {
    socket: UdpSocket,
    port: u16,
    instance_id: String,
    local_service_name: String,
    local_host_name: String,
    joined_ips: HashSet<Ipv4Addr>,
    joined_unspecified: bool,
    advertised: HashMap<Option<Ipv4Addr>, ServiceAnnouncement>,
    last_multicast_announce: HashMap<Option<Ipv4Addr>, Instant>,
    unicast_reply_times: HashMap<SocketAddr, Instant>,
    cache: MdnsCache,
    last_device_name: String,
    last_adapters: Vec<adapters::Adapter>,
}

impl MdnsRuntime {
    fn new(socket: UdpSocket, port: u16) -> Self {
        let instance_id = discovery_id().to_string();
        let local_service_name = normalize_dns_name(&service_instance_name(&instance_id));
        let local_host_name = normalize_dns_name(&target_host_name(&instance_id));
        let last_device_name = prefs::snapshot().device_name;
        let last_adapters = adapters::list().unwrap_or_default();
        Self {
            socket,
            port,
            instance_id,
            local_service_name,
            local_host_name,
            joined_ips: HashSet::new(),
            joined_unspecified: false,
            advertised: HashMap::new(),
            last_multicast_announce: HashMap::new(),
            unicast_reply_times: HashMap::new(),
            cache: MdnsCache::default(),
            last_device_name,
            last_adapters,
        }
    }

    fn refresh_adapters(&mut self) -> Vec<adapters::Adapter> {
        match adapters::list() {
            Ok(list) => {
                self.last_adapters = list.clone();
                list
            }
            Err(err) => {
                log::debug!("mDNS adapter refresh failed; reusing last snapshot: {err}");
                self.last_adapters.clone()
            }
        }
    }

    fn current_targets(
        &self,
        all_adapters: &[adapters::Adapter],
        disabled: &[String],
    ) -> Vec<Option<Ipv4Addr>> {
        let enabled = enabled_adapter_ips(all_adapters, disabled);
        if !enabled.is_empty() {
            enabled.into_iter().map(Some).collect()
        } else if allow_unspecified_fallback(all_adapters) {
            vec![None]
        } else {
            Vec::new()
        }
    }

    fn should_answer_qu_unicast(&self, iface: Option<Ipv4Addr>, now: Instant) -> bool {
        // RFC 6762 §5.4: answer QU via unicast only if we have multicast-announced
        // on this interface within TTL/4; otherwise answer via multicast so other
        // peers also refresh their caches.
        self.last_multicast_announce
            .get(&iface)
            .is_some_and(|last| now.duration_since(*last) < MDNS_QU_RECENT_MULTICAST)
    }

    /// Synchronizes multicast group memberships with the currently enabled
    /// adapters, sending TTL=0 goodbye packets for any adapter that was
    /// removed or disabled. Returns `true` if the set of active interfaces changed.
    async fn sync_interfaces(
        &mut self,
        all_adapters: &[adapters::Adapter],
        disabled: &[String],
    ) -> bool {
        let enabled = enabled_adapter_ips(all_adapters, disabled);
        let enabled_set: HashSet<Ipv4Addr> = enabled.iter().copied().collect();
        let mut changed = false;

        // Remove interfaces that are no longer enabled/present.
        let stale_ips: Vec<Ipv4Addr> = self
            .joined_ips
            .iter()
            .copied()
            .filter(|ip| !enabled_set.contains(ip))
            .collect();
        for ip in stale_ips {
            if let Some(old_ann) = self.advertised.remove(&Some(ip)) {
                let goodbye = build_service_response(&old_ann, 0, 0, None);
                let _ = send_multicast_on(&self.socket, Some(ip), &goodbye).await;
            }
            let _ = self.socket.leave_multicast_v4(MDNS_MULTICAST_V4, ip);
            self.joined_ips.remove(&ip);
            self.last_multicast_announce.remove(&Some(ip));
            changed = true;
        }

        if !enabled.is_empty() {
            if self.joined_unspecified {
                if let Some(old_ann) = self.advertised.remove(&None) {
                    let goodbye = build_service_response(&old_ann, 0, 0, None);
                    let _ = send_multicast_on(&self.socket, None, &goodbye).await;
                }
                let _ = self
                    .socket
                    .leave_multicast_v4(MDNS_MULTICAST_V4, Ipv4Addr::UNSPECIFIED);
                self.joined_unspecified = false;
                self.last_multicast_announce.remove(&None);
                changed = true;
            }
            for ip in enabled {
                if !self.joined_ips.contains(&ip) {
                    match self.socket.join_multicast_v4(MDNS_MULTICAST_V4, ip) {
                        Ok(()) => {
                            self.joined_ips.insert(ip);
                            changed = true;
                        }
                        Err(err) => {
                            log::debug!("mDNS could not join multicast on {ip}: {err}");
                        }
                    }
                }
            }
        } else if allow_unspecified_fallback(all_adapters) {
            if !self.joined_unspecified {
                match self
                    .socket
                    .join_multicast_v4(MDNS_MULTICAST_V4, Ipv4Addr::UNSPECIFIED)
                {
                    Ok(()) => {
                        self.joined_unspecified = true;
                        changed = true;
                    }
                    Err(err) => {
                        log::debug!("mDNS could not join default multicast interface: {err}");
                    }
                }
            }
        } else if self.joined_unspecified {
            if let Some(old_ann) = self.advertised.remove(&None) {
                let goodbye = build_service_response(&old_ann, 0, 0, None);
                let _ = send_multicast_on(&self.socket, None, &goodbye).await;
            }
            let _ = self
                .socket
                .leave_multicast_v4(MDNS_MULTICAST_V4, Ipv4Addr::UNSPECIFIED);
            self.joined_unspecified = false;
            self.last_multicast_announce.remove(&None);
            changed = true;
        }

        changed
    }

    async fn announce_on(&mut self, iface: Option<Ipv4Addr>, device_name: &str, force: bool) {
        let now = Instant::now();
        if !force
            && self
                .last_multicast_announce
                .get(&iface)
                .is_some_and(|last| now.duration_since(*last) < MDNS_RESPONSE_COOLDOWN)
        {
            return;
        }
        let ann = ServiceAnnouncement {
            instance_id: self.instance_id.clone(),
            device_name: device_name.to_string(),
            port: self.port,
            ip: iface,
        };
        let packet = build_service_response(&ann, MDNS_TTL_SECS, 0, None);
        match send_multicast_on(&self.socket, iface, &packet).await {
            Ok(()) => {
                self.advertised.insert(iface, ann);
                self.last_multicast_announce.insert(iface, now);
            }
            Err(err) => {
                log::debug!("mDNS announce failed on {:?}: {err}", iface);
            }
        }
    }

    async fn announce_all(
        &mut self,
        all_adapters: &[adapters::Adapter],
        disabled: &[String],
        device_name: &str,
        force: bool,
    ) {
        let targets = self.current_targets(all_adapters, disabled);
        for iface in targets {
            if iface.is_some_and(|ip| !self.joined_ips.contains(&ip)) {
                continue;
            }
            if iface.is_none() && !self.joined_unspecified {
                continue;
            }
            self.announce_on(iface, device_name, force).await;
        }
        self.last_device_name = device_name.to_string();
    }

    async fn send_browse_query_all(
        &mut self,
        all_adapters: &[adapters::Adapter],
        disabled: &[String],
    ) {
        let now = Instant::now();
        self.cache.prune(now);
        let known = self.cache.known_ptr_answers(now, &self.local_service_name);
        let query = build_ptr_query(false, &known);
        let targets = self.current_targets(all_adapters, disabled);
        for iface in targets {
            if iface.is_some_and(|ip| !self.joined_ips.contains(&ip)) {
                continue;
            }
            if iface.is_none() && !self.joined_unspecified {
                continue;
            }
            if let Err(err) = send_multicast_on(&self.socket, iface, &query).await {
                log::debug!("mDNS query send failed on {:?}: {err}", iface);
            }
        }
    }

    async fn handle_packet(&mut self, state: &LanState, bytes: &[u8], from: SocketAddr) {
        let IpAddr::V4(from_ip) = from.ip() else {
            return;
        };
        let Some(packet) = parse_packet(bytes) else {
            return;
        };

        if packet.is_response {
            // RFC 6762 §6: mDNS responses MUST originate from UDP port 5353.
            if from.port() != MDNS_PORT {
                return;
            }
            let now = Instant::now();
            self.cache.prune(now);
            if !response_relevant_to_siphon(&packet, &self.cache) {
                return;
            }
            let ExtractedResponse {
                events,
                follow_up_queries,
            } = extract_response_events(&packet, from_ip, &mut self.cache, now);
            for event in events {
                match event {
                    MdnsEvent::Announce(peer) => {
                        let _ = record_discovered_peer(
                            state,
                            peer.ip,
                            &peer.name,
                            peer.port,
                            peer.instance_id.as_deref(),
                        );
                    }
                    MdnsEvent::Goodbye { instance_id, ip } => {
                        if instance_id.as_deref() == Some(self.instance_id.as_str()) {
                            continue;
                        }
                        remove_discovered_peer(state, instance_id.as_deref(), ip);
                    }
                }
            }
            if !follow_up_queries.is_empty() {
                let prefs_now = prefs::snapshot();
                let all_adapters = self.refresh_adapters();
                if !is_blocked_by_disabled_adapters(
                    from_ip,
                    &all_adapters,
                    &prefs_now.disabled_adapters,
                ) {
                    let refs: Vec<(&str, u16)> = follow_up_queries
                        .iter()
                        .take(8)
                        .map(|(n, t)| (n.as_str(), *t))
                        .collect();
                    let query = build_query(&refs, false);
                    if let Some(local_ip) = matching_enabled_adapter_ip(
                        from_ip,
                        &all_adapters,
                        &prefs_now.disabled_adapters,
                    ) {
                        if self.joined_ips.contains(&local_ip) {
                            let _ = send_multicast_on(&self.socket, Some(local_ip), &query).await;
                        }
                    } else if self.joined_unspecified {
                        let _ = send_multicast_on(&self.socket, None, &query).await;
                    }
                }
            }
            return;
        }

        // Handle incoming mDNS query. Filter by our names before loading
        // preferences or refreshing adapters for unrelated traffic.
        let matching_questions: Vec<&MdnsQuestion> = packet
            .questions
            .iter()
            .filter(|q| question_matches_local(q, &self.local_service_name, &self.local_host_name))
            .collect();
        if matching_questions.is_empty() {
            return;
        }

        let prefs_now = prefs::snapshot();
        let all_adapters = self.refresh_adapters();

        // Ignore our own browse queries looped back over multicast so query
        // ticks don't trigger redundant self-announcements.
        let self_originated_browse = all_adapters
            .iter()
            .any(|adapter| adapter.ip.parse::<Ipv4Addr>().ok() == Some(from_ip))
            && packet.questions.iter().any(|q| {
                matches!(q.qtype, DNS_TYPE_PTR | DNS_TYPE_ANY)
                    && normalize_dns_name(&q.name) == SERVICE_TYPE
            });
        if self_originated_browse {
            return;
        }
        if is_blocked_by_disabled_adapters(from_ip, &all_adapters, &prefs_now.disabled_adapters) {
            return;
        }

        let matched_iface =
            matching_enabled_adapter_ip(from_ip, &all_adapters, &prefs_now.disabled_adapters);

        if is_known_answer_suppressed(
            &matching_questions,
            &packet.answers,
            &self.local_service_name,
            &self.local_host_name,
            self.port,
            matched_iface,
        ) {
            return;
        }

        let now = Instant::now();
        let legacy_unicast = from.port() != MDNS_PORT;
        let qu_requested = !legacy_unicast && matching_questions.iter().any(|q| q.unicast_response);
        let send_unicast =
            legacy_unicast || (qu_requested && self.should_answer_qu_unicast(matched_iface, now));

        if send_unicast {
            if self
                .unicast_reply_times
                .get(&from)
                .is_some_and(|last| now.duration_since(*last) < MDNS_RESPONSE_COOLDOWN)
            {
                return;
            }
            if self.unicast_reply_times.len() >= MAX_REPLY_TRACKED {
                self.unicast_reply_times
                    .retain(|_, at| now.duration_since(*at) < Duration::from_secs(30));
            }
            if self.unicast_reply_times.len() < MAX_REPLY_TRACKED
                || self.unicast_reply_times.contains_key(&from)
            {
                self.unicast_reply_times.insert(from, now);
            } else {
                return;
            }
            let ip_for_reply = matched_iface.or_else(|| {
                enabled_adapter_ips(&all_adapters, &prefs_now.disabled_adapters)
                    .into_iter()
                    .next()
            });
            let ann = ServiceAnnouncement {
                instance_id: self.instance_id.clone(),
                device_name: prefs_now.device_name.clone(),
                port: self.port,
                ip: ip_for_reply,
            };
            let reply = if legacy_unicast {
                build_service_response(&ann, MDNS_TTL_SECS, packet.id, Some(&packet.questions))
            } else {
                build_service_response(&ann, MDNS_TTL_SECS, 0, None)
            };
            let _ = self.socket.send_to(&reply, from).await;
        } else if let Some(iface) = matched_iface {
            if self.joined_ips.contains(&iface) {
                self.announce_on(Some(iface), &prefs_now.device_name, false)
                    .await;
            }
        } else {
            self.announce_all(
                &all_adapters,
                &prefs_now.disabled_adapters,
                &prefs_now.device_name,
                false,
            )
            .await;
        }
    }

    async fn shutdown(mut self) {
        let entries: Vec<(Option<Ipv4Addr>, ServiceAnnouncement)> =
            self.advertised.drain().collect();
        for (iface, ann) in entries {
            let goodbye = build_service_response(&ann, 0, 0, None);
            let _ = send_multicast_on(&self.socket, iface, &goodbye).await;
        }
        for ip in self.joined_ips.drain() {
            let _ = self.socket.leave_multicast_v4(MDNS_MULTICAST_V4, ip);
        }
        if self.joined_unspecified {
            let _ = self
                .socket
                .leave_multicast_v4(MDNS_MULTICAST_V4, Ipv4Addr::UNSPECIFIED);
            self.joined_unspecified = false;
        }
    }
}

pub(super) async fn mdns_loop(state: LanState, port: u16, mut shutdown: watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    let socket = match bind_mdns_socket() {
        Ok(s) => s,
        Err(err) => {
            log::warn!(
                "mDNS discovery unavailable (could not bind UDP {MDNS_PORT}); falling back to UDP broadcast: {err}"
            );
            return;
        }
    };

    let mut runtime = MdnsRuntime::new(socket, port);
    let mut event_rx = events::subscribe();

    // Initial interface sync, announcement, and browse query.
    {
        let prefs_now = prefs::snapshot();
        let all_adapters = runtime.refresh_adapters();
        runtime
            .sync_interfaces(&all_adapters, &prefs_now.disabled_adapters)
            .await;
        runtime
            .announce_all(
                &all_adapters,
                &prefs_now.disabled_adapters,
                &prefs_now.device_name,
                true,
            )
            .await;
        runtime
            .send_browse_query_all(&all_adapters, &prefs_now.disabled_adapters)
            .await;
    }

    // RFC 6762 §5.2 continuous query backoff (1s -> 2s -> 4s -> ... -> 60s)
    // alongside periodic unsolicited announcements to keep peer freshness under
    // Siphon's stale window on broadcast-blocked networks.
    let mut query_delay = MDNS_QUERY_INITIAL_INTERVAL;
    let query_sleep = tokio::time::sleep(query_delay);
    tokio::pin!(query_sleep);

    let mut announce_ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + MDNS_ANNOUNCE_INTERVAL,
        MDNS_ANNOUNCE_INTERVAL,
    );
    announce_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut buf = [0u8; 8192];
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = &mut query_sleep => {
                let prefs_now = prefs::snapshot();
                let all_adapters = runtime.refresh_adapters();
                let ifaces_changed = runtime
                    .sync_interfaces(&all_adapters, &prefs_now.disabled_adapters)
                    .await;
                if ifaces_changed {
                    query_delay = MDNS_QUERY_INITIAL_INTERVAL;
                }
                runtime
                    .send_browse_query_all(&all_adapters, &prefs_now.disabled_adapters)
                    .await;
                query_delay = next_query_backoff(query_delay);
                query_sleep
                    .as_mut()
                    .reset(tokio::time::Instant::now() + query_delay);
            }
            ev = event_rx.recv() => {
                let should_refresh = matches!(
                    ev,
                    Ok(("prefs-updated", _)) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
                );
                if should_refresh {
                    let prefs_now = prefs::snapshot();
                    let all_adapters = runtime.refresh_adapters();
                    let ifaces_changed = runtime
                        .sync_interfaces(&all_adapters, &prefs_now.disabled_adapters)
                        .await;
                    let name_changed = prefs_now.device_name != runtime.last_device_name;
                    if ifaces_changed || name_changed {
                        runtime
                            .announce_all(
                                &all_adapters,
                                &prefs_now.disabled_adapters,
                                &prefs_now.device_name,
                                true,
                            )
                            .await;
                        if ifaces_changed {
                            runtime
                                .send_browse_query_all(&all_adapters, &prefs_now.disabled_adapters)
                                .await;
                            query_delay = MDNS_QUERY_INITIAL_INTERVAL;
                            query_sleep
                                .as_mut()
                                .reset(tokio::time::Instant::now() + query_delay);
                        }
                    }
                }
            }
            _ = announce_ticker.tick() => {
                prune_stale_peers(&state);
                let now = Instant::now();
                runtime
                    .unicast_reply_times
                    .retain(|_, at| now.duration_since(*at) < Duration::from_secs(30));

                let prefs_now = prefs::snapshot();
                let all_adapters = runtime.refresh_adapters();
                let ifaces_changed = runtime
                    .sync_interfaces(&all_adapters, &prefs_now.disabled_adapters)
                    .await;
                let name_changed = prefs_now.device_name != runtime.last_device_name;
                runtime
                    .announce_all(
                        &all_adapters,
                        &prefs_now.disabled_adapters,
                        &prefs_now.device_name,
                        name_changed || ifaces_changed,
                    )
                    .await;
                if ifaces_changed {
                    query_delay = MDNS_QUERY_INITIAL_INTERVAL;
                    query_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::now() + query_delay);
                }
            }
            received = runtime.socket.recv_from(&mut buf) => {
                match received {
                    Ok((n, from)) => {
                        runtime.handle_packet(&state, &buf[..n], from).await;
                    }
                    Err(err) => {
                        // Windows raises WSAECONNRESET (10054) on UDP sockets
                        // after an ICMP Port Unreachable for a unicast reply.
                        if matches!(
                            err.kind(),
                            ErrorKind::ConnectionReset
                                | ErrorKind::WouldBlock
                                | ErrorKind::Interrupted
                        ) {
                            tokio::task::yield_now().await;
                        } else {
                            log::debug!("mDNS recv error: {err}");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    }

    runtime.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptr_query_roundtrip_and_known_answers() {
        let bytes = build_ptr_query(false, &[]);
        let pkt = parse_packet(&bytes).expect("valid query packet");
        assert!(!pkt.is_response);
        assert_eq!(pkt.id, 0);
        assert_eq!(pkt.questions.len(), 1);
        assert!(pkt.answers.is_empty());
        assert_eq!(pkt.questions[0].name, SERVICE_TYPE);
        assert_eq!(pkt.questions[0].qtype, DNS_TYPE_PTR);
        assert_eq!(pkt.questions[0].qclass, DNS_CLASS_IN);
        assert!(!pkt.questions[0].unicast_response);

        let known = vec![("siphon-peer1._siphon._tcp.local".to_string(), 90u32)];
        let qu_bytes = build_ptr_query(true, &known);
        let qu_pkt = parse_packet(&qu_bytes).expect("valid QU query with known answers");
        assert!(qu_pkt.questions[0].unicast_response);
        assert_eq!(qu_pkt.questions[0].qclass, DNS_CLASS_IN);
        assert_eq!(qu_pkt.answers.len(), 1);
        assert_eq!(qu_pkt.answers[0].ttl, 90);
        assert_eq!(
            qu_pkt.answers[0].rdata,
            RData::Ptr("siphon-peer1._siphon._tcp.local".to_string())
        );
    }

    #[test]
    fn query_backoff_doubles_and_caps_at_max() {
        assert_eq!(
            next_query_backoff(Duration::from_secs(1)),
            Duration::from_secs(2)
        );
        assert_eq!(
            next_query_backoff(Duration::from_secs(2)),
            Duration::from_secs(4)
        );
        assert_eq!(
            next_query_backoff(Duration::from_secs(32)),
            MDNS_QUERY_MAX_INTERVAL
        );
        assert_eq!(
            next_query_backoff(MDNS_QUERY_MAX_INTERVAL),
            MDNS_QUERY_MAX_INTERVAL
        );
    }

    #[test]
    fn known_answer_suppression_honors_half_ttl_threshold() {
        let q = MdnsQuestion {
            name: SERVICE_TYPE.to_string(),
            qtype: DNS_TYPE_PTR,
            qclass: DNS_CLASS_IN,
            unicast_response: false,
        };
        let local_svc = "siphon-abc._siphon._tcp.local";
        let local_host = "siphon-abc.local";

        // TTL >= MDNS_TTL_SECS / 2 (60s) -> suppress.
        let fresh_ka = vec![MdnsRecord {
            name: SERVICE_TYPE.to_string(),
            rtype: DNS_TYPE_PTR,
            rclass: DNS_CLASS_IN,
            cache_flush: false,
            ttl: MDNS_TTL_SECS / 2,
            rdata: RData::Ptr(local_svc.to_string()),
        }];
        assert!(is_known_answer_suppressed(
            &[&q],
            &fresh_ka,
            local_svc,
            local_host,
            47321,
            None,
        ));

        // TTL < MDNS_TTL_SECS / 2 -> do NOT suppress.
        let stale_ka = vec![MdnsRecord {
            name: SERVICE_TYPE.to_string(),
            rtype: DNS_TYPE_PTR,
            rclass: DNS_CLASS_IN,
            cache_flush: false,
            ttl: MDNS_TTL_SECS / 2 - 1,
            rdata: RData::Ptr(local_svc.to_string()),
        }];
        assert!(!is_known_answer_suppressed(
            &[&q],
            &stale_ka,
            local_svc,
            local_host,
            47321,
            None,
        ));
    }

    #[test]
    fn service_announcement_and_goodbye_roundtrip() {
        let ann = ServiceAnnouncement {
            instance_id: "0123456789abcdef0123456789abcdef".to_string(),
            device_name: "Studio PC 🚀".to_string(),
            port: 47321,
            ip: Some(Ipv4Addr::new(192, 168, 1, 55)),
        };

        let bytes = build_service_response(&ann, MDNS_TTL_SECS, 0, None);
        let pkt = parse_packet(&bytes).expect("valid announce packet");
        assert!(pkt.is_response);
        assert_eq!(pkt.answers.len(), 4);

        // PTR must NOT have cache-flush; SRV/TXT/A MUST have cache-flush when TTL > 0.
        assert!(!pkt.answers[0].cache_flush);
        assert!(pkt.answers[1].cache_flush);
        assert!(pkt.answers[2].cache_flush);
        assert!(pkt.answers[3].cache_flush);

        let mut cache = MdnsCache::default();
        let now = Instant::now();
        let extracted =
            extract_response_events(&pkt, Ipv4Addr::new(192, 168, 1, 55), &mut cache, now);
        assert!(extracted.follow_up_queries.is_empty());
        assert_eq!(
            extracted.events,
            vec![MdnsEvent::Announce(MdnsPeer {
                instance_id: Some("0123456789abcdef0123456789abcdef".to_string()),
                name: "Studio PC 🚀".to_string(),
                port: 47321,
                ip: Ipv4Addr::new(192, 168, 1, 55),
            })]
        );
        // Active PTR is eligible for Known-Answer Suppression.
        assert_eq!(
            cache.known_ptr_answers(now, "siphon-other._siphon._tcp.local"),
            vec![(
                "siphon-0123456789abcdef0123456789abcdef._siphon._tcp.local".to_string(),
                MDNS_TTL_SECS
            )]
        );

        // Goodbye (TTL = 0) clears cache-flush, evicts host A cache, and produces MdnsEvent::Goodbye.
        let goodbye_bytes = build_service_response(&ann, 0, 0, None);
        let goodbye_pkt = parse_packet(&goodbye_bytes).expect("valid goodbye packet");
        assert!(
            goodbye_pkt
                .answers
                .iter()
                .all(|r| r.ttl == 0 && !r.cache_flush)
        );
        let goodbye = extract_response_events(
            &goodbye_pkt,
            Ipv4Addr::new(192, 168, 1, 55),
            &mut cache,
            now,
        );
        assert_eq!(
            goodbye.events,
            vec![MdnsEvent::Goodbye {
                instance_id: Some("0123456789abcdef0123456789abcdef".to_string()),
                ip: Some(Ipv4Addr::new(192, 168, 1, 55)),
            }]
        );
        assert!(cache.hosts.is_empty());
        assert!(cache.services.is_empty());
    }

    #[test]
    fn multibyte_utf8_service_label_never_panics() {
        // "éééé" is 8 UTF-8 bytes; byte index 7 is NOT a char boundary!
        let svc_name = "éééé._siphon._tcp.local".to_string();
        assert_eq!(extract_instance_id_from_service_name(&svc_name), None);
        assert_eq!(default_service_display_name(&svc_name), "éééé");

        let mut cache = MdnsCache::default();
        let now = Instant::now();
        let from_ip = Ipv4Addr::new(192, 168, 1, 88);

        // Active PTR + SRV without TXT.
        let announce = MdnsPacket {
            id: 0,
            is_response: true,
            questions: vec![],
            answers: vec![
                MdnsRecord {
                    name: SERVICE_TYPE.to_string(),
                    rtype: DNS_TYPE_PTR,
                    rclass: DNS_CLASS_IN,
                    cache_flush: false,
                    ttl: 120,
                    rdata: RData::Ptr(svc_name.clone()),
                },
                MdnsRecord {
                    name: svc_name.clone(),
                    rtype: DNS_TYPE_SRV,
                    rclass: DNS_CLASS_IN,
                    cache_flush: true,
                    ttl: 120,
                    rdata: RData::Srv {
                        priority: 0,
                        weight: 0,
                        port: 47321,
                        target: "host.local".to_string(),
                    },
                },
            ],
            authorities: vec![],
            additionals: vec![],
        };
        let res = extract_response_events(&announce, from_ip, &mut cache, now);
        assert_eq!(
            res.events,
            vec![MdnsEvent::Announce(MdnsPeer {
                instance_id: None,
                name: "éééé".to_string(),
                port: 47321,
                ip: from_ip,
            })]
        );

        // Goodbye PTR with multibyte label must also never panic.
        let goodbye = MdnsPacket {
            id: 0,
            is_response: true,
            questions: vec![],
            answers: vec![MdnsRecord {
                name: SERVICE_TYPE.to_string(),
                rtype: DNS_TYPE_PTR,
                rclass: DNS_CLASS_IN,
                cache_flush: false,
                ttl: 0,
                rdata: RData::Ptr(svc_name),
            }],
            authorities: vec![],
            additionals: vec![],
        };
        let bye = extract_response_events(&goodbye, from_ip, &mut cache, now);
        assert_eq!(
            bye.events,
            vec![MdnsEvent::Goodbye {
                instance_id: None,
                ip: Some(from_ip),
            }]
        );
    }

    #[test]
    fn cache_flush_txt_clears_omitted_fields_and_prefers_live_from_ip() {
        let mut cache = MdnsCache::default();
        let now = Instant::now();
        let svc_name = "siphon-peer7._siphon._tcp.local".to_string();
        let host_name = "siphon-peer7.local".to_string();

        // Initial announcement on 192.168.1.50 with TXT name="OldName".
        let pkt1 = MdnsPacket {
            id: 0,
            is_response: true,
            questions: vec![],
            answers: vec![
                MdnsRecord {
                    name: svc_name.clone(),
                    rtype: DNS_TYPE_SRV,
                    rclass: DNS_CLASS_IN,
                    cache_flush: true,
                    ttl: 120,
                    rdata: RData::Srv {
                        priority: 0,
                        weight: 0,
                        port: 47321,
                        target: host_name.clone(),
                    },
                },
                MdnsRecord {
                    name: svc_name.clone(),
                    rtype: DNS_TYPE_TXT,
                    rclass: DNS_CLASS_IN,
                    cache_flush: true,
                    ttl: 120,
                    rdata: RData::Txt(vec![
                        ("id".into(), Some("peer7".into())),
                        ("name".into(), Some("OldName".into())),
                    ]),
                },
                MdnsRecord {
                    name: host_name.clone(),
                    rtype: DNS_TYPE_A,
                    rclass: DNS_CLASS_IN,
                    cache_flush: true,
                    ttl: 120,
                    rdata: RData::A(Ipv4Addr::new(192, 168, 1, 50)),
                },
            ],
            authorities: vec![],
            additionals: vec![],
        };
        let _ = extract_response_events(&pkt1, Ipv4Addr::new(192, 168, 1, 50), &mut cache, now);

        // Cache-flush TXT update omitting `name`, arriving from a new NIC IP without an A record.
        let pkt2 = MdnsPacket {
            id: 0,
            is_response: true,
            questions: vec![],
            answers: vec![MdnsRecord {
                name: svc_name,
                rtype: DNS_TYPE_TXT,
                rclass: DNS_CLASS_IN,
                cache_flush: true,
                ttl: 120,
                rdata: RData::Txt(vec![("id".into(), Some("peer7".into()))]),
            }],
            authorities: vec![],
            additionals: vec![],
        };
        let res2 = extract_response_events(&pkt2, Ipv4Addr::new(192, 168, 1, 99), &mut cache, now);
        assert_eq!(
            res2.events,
            vec![MdnsEvent::Announce(MdnsPeer {
                instance_id: Some("peer7".to_string()),
                name: "Windows PC".to_string(),
                port: 47321,
                ip: Ipv4Addr::new(192, 168, 1, 99),
            })]
        );
    }

    #[test]
    fn parser_supports_dns_name_compression_and_rejects_cycles() {
        // Hand-craft a response with a compression pointer in PTR target pointing
        // back to `_siphon._tcp.local` at offset 12.
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&0u16.to_be_bytes()); // id
        pkt.extend_from_slice(&DNS_FLAG_RESPONSE_AA.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes()); // qd
        pkt.extend_from_slice(&1u16.to_be_bytes()); // an
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ns
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ar

        let service_offset = pkt.len(); // 12
        assert!(write_dns_name(&mut pkt, SERVICE_TYPE));
        pkt.extend_from_slice(&DNS_TYPE_PTR.to_be_bytes());
        pkt.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        // RDATA: label "siphon-abc" + pointer to offset 12
        let mut rdata = Vec::new();
        rdata.push(10);
        rdata.extend_from_slice(b"siphon-abc");
        rdata.push(0xC0 | ((service_offset >> 8) as u8));
        rdata.push((service_offset & 0xFF) as u8);
        pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&rdata);

        let parsed = parse_packet(&pkt).expect("compressed PTR parses");
        assert_eq!(
            parsed.answers[0].rdata,
            RData::Ptr("siphon-abc._siphon._tcp.local".to_string())
        );

        // Cyclic compression pointer pointing to itself at offset 12 must fail safely.
        let mut cyclic = vec![0u8; 12];
        cyclic[4..6].copy_from_slice(&1u16.to_be_bytes()); // qdcount = 1
        cyclic.extend_from_slice(&[0xC0, 0x0C, 0x00, 0x0C, 0x00, 0x01]);
        assert!(parse_packet(&cyclic).is_none());

        // Truncated packet must return None without panicking.
        assert!(parse_packet(&pkt[..10]).is_none());
        assert!(parse_packet(&pkt[..pkt.len() - 3]).is_none());
    }

    #[test]
    fn split_mdns_responses_reassemble_via_cache() {
        let mut cache = MdnsCache::default();
        let now = Instant::now();
        let from_ip = Ipv4Addr::new(192, 168, 2, 77);
        let svc_name = "siphon-peer99._siphon._tcp.local".to_string();
        let host_name = "siphon-peer99.local".to_string();

        // Packet 1: PTR only -> yields follow-up SRV+TXT queries.
        let ptr_only = MdnsPacket {
            id: 0,
            is_response: true,
            questions: vec![],
            answers: vec![MdnsRecord {
                name: SERVICE_TYPE.to_string(),
                rtype: DNS_TYPE_PTR,
                rclass: DNS_CLASS_IN,
                cache_flush: false,
                ttl: 120,
                rdata: RData::Ptr(svc_name.clone()),
            }],
            authorities: vec![],
            additionals: vec![],
        };
        let res1 = extract_response_events(&ptr_only, from_ip, &mut cache, now);
        assert!(res1.events.is_empty());
        assert_eq!(res1.follow_up_queries.len(), 2);

        // Packet 2: SRV + TXT (without A) -> falls back cleanly to from_ip.
        let srv_txt = MdnsPacket {
            id: 0,
            is_response: true,
            questions: vec![],
            answers: vec![
                MdnsRecord {
                    name: svc_name.clone(),
                    rtype: DNS_TYPE_SRV,
                    rclass: DNS_CLASS_IN,
                    cache_flush: true,
                    ttl: 120,
                    rdata: RData::Srv {
                        priority: 0,
                        weight: 0,
                        port: 47329,
                        target: host_name,
                    },
                },
                MdnsRecord {
                    name: svc_name,
                    rtype: DNS_TYPE_TXT,
                    rclass: DNS_CLASS_IN,
                    cache_flush: true,
                    ttl: 120,
                    rdata: RData::Txt(vec![
                        ("v".into(), Some("1".into())),
                        ("id".into(), Some("peer99".into())),
                        ("name".into(), Some("MacBook".into())),
                        ("port".into(), Some("47329".into())),
                    ]),
                },
            ],
            authorities: vec![],
            additionals: vec![],
        };
        let res2 = extract_response_events(&srv_txt, from_ip, &mut cache, now);
        assert_eq!(
            res2.events,
            vec![MdnsEvent::Announce(MdnsPeer {
                instance_id: Some("peer99".to_string()),
                name: "MacBook".to_string(),
                port: 47329,
                ip: from_ip,
            })]
        );
    }

    #[test]
    fn txt_truncates_long_multibyte_device_name_without_splitting_utf8() {
        let ann = ServiceAnnouncement {
            instance_id: "abc".to_string(),
            device_name: "🚀".repeat(64), // 64 chars = 256 UTF-8 bytes
            port: 47321,
            ip: Some(Ipv4Addr::new(192, 168, 1, 20)),
        };
        let bytes = build_service_response(&ann, MDNS_TTL_SECS, 0, None);
        let pkt = parse_packet(&bytes).expect("long multibyte name encodes cleanly");
        let mut cache = MdnsCache::default();
        let res = extract_response_events(
            &pkt,
            Ipv4Addr::new(192, 168, 1, 20),
            &mut cache,
            Instant::now(),
        );
        assert_eq!(res.events.len(), 1);
        match &res.events[0] {
            MdnsEvent::Announce(peer) => {
                // 250 / 4 = 62 complete 4-byte emoji characters.
                assert_eq!(peer.name, "🚀".repeat(62));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn legacy_unicast_response_echoes_query_id_questions_and_caps_ttl() {
        let q = MdnsQuestion {
            name: SERVICE_TYPE.to_string(),
            qtype: DNS_TYPE_PTR,
            qclass: DNS_CLASS_IN,
            unicast_response: false,
        };
        let ann = ServiceAnnouncement {
            instance_id: "deadbeef".to_string(),
            device_name: "Desktop".to_string(),
            port: 47321,
            ip: Some(Ipv4Addr::new(192, 168, 1, 9)),
        };
        let bytes = build_service_response(&ann, MDNS_TTL_SECS, 0x1234, Some(&[q]));
        let pkt = parse_packet(&bytes).expect("valid legacy unicast response");
        assert_eq!(pkt.id, 0x1234);
        assert_eq!(pkt.questions.len(), 1);
        assert!(
            pkt.answers
                .iter()
                .all(|r| r.ttl <= MDNS_LEGACY_TTL_SECS && !r.cache_flush)
        );
    }

    #[tokio::test]
    async fn mdns_loop_exits_cleanly_on_immediate_shutdown_and_preserves_fallback() {
        let state = LanState::default();
        let (tx, rx) = watch::channel(true);
        // Shutdown already signaled -> returns immediately without failing.
        mdns_loop(state.clone(), 47321, rx).await;
        drop(tx);

        // Live start + shutdown completes promptly without hanging even if
        // multicast is unavailable or port 5353 is busy.
        let (tx2, rx2) = watch::channel(false);
        let handle = tokio::spawn(mdns_loop(state, 47321, rx2));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = tx2.send(true);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("mdns_loop shuts down within timeout")
            .expect("mdns_loop task does not panic");
    }

    #[tokio::test]
    async fn runtime_answers_queries_suppresses_known_rejects_non_5353_and_handles_goodbye() {
        let server_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind server socket");
        let client_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind client socket");
        let client_addr = client_sock.local_addr().unwrap();

        let state = LanState::default();
        let mut runtime = MdnsRuntime::new(server_sock, 47999);

        // 1. Legacy unicast PTR query with Known Answer for our service is suppressed.
        let ka_query = build_ptr_query(
            false,
            &[(runtime.local_service_name.clone(), MDNS_TTL_SECS)],
        );
        runtime.handle_packet(&state, &ka_query, client_addr).await;
        let mut buf = [0u8; 2048];
        assert!(
            tokio::time::timeout(Duration::from_millis(80), client_sock.recv_from(&mut buf))
                .await
                .is_err(),
            "known-answer query should be suppressed"
        );

        // 2. Legacy unicast PTR query without Known Answer receives a unicast response.
        let mut query = build_ptr_query(false, &[]);
        query[0..2].copy_from_slice(&0x4242u16.to_be_bytes());
        runtime.handle_packet(&state, &query, client_addr).await;

        let (n, _) = tokio::time::timeout(Duration::from_secs(1), client_sock.recv_from(&mut buf))
            .await
            .expect("received legacy unicast mDNS reply")
            .expect("recv_from succeeded");
        let reply = parse_packet(&buf[..n]).expect("reply parses");
        assert!(reply.is_response);
        assert_eq!(reply.id, 0x4242);
        assert!(
            reply
                .answers
                .iter()
                .any(|r| { matches!(r.rdata, RData::Srv { port: 47999, .. }) })
        );
        assert!(reply.answers.iter().any(|r| {
            matches!(&r.rdata, RData::Txt(pairs) if pairs.iter().any(|(k, v)| k == "id" && v.as_deref() == Some(discovery_id())))
        }));

        // 3. QU unicast selection respects TTL/4 recent multicast rule (RFC 6762 §5.4).
        let now = Instant::now();
        assert!(!runtime.should_answer_qu_unicast(None, now));
        runtime.last_multicast_announce.insert(None, now);
        assert!(runtime.should_answer_qu_unicast(None, now));

        // 4. Response from a non-5353 source port MUST be ignored (RFC 6762 §6).
        let remote_ip = Ipv4Addr::new(198, 51, 100, 20);
        let remote_ann = ServiceAnnouncement {
            instance_id: "remote-peer-id-1".to_string(),
            device_name: "Remote Studio".to_string(),
            port: 48123,
            ip: Some(remote_ip),
        };
        let remote_bytes = build_service_response(&remote_ann, MDNS_TTL_SECS, 0, None);
        runtime
            .handle_packet(&state, &remote_bytes, SocketAddr::from((remote_ip, 12345)))
            .await;
        assert!(state.inner.discovered.lock().unwrap().is_empty());

        // 5. Self-announcement from port 5353 must be ignored (no self-discovery loop).
        let self_ann = ServiceAnnouncement {
            instance_id: discovery_id().to_string(),
            device_name: "Self PC".to_string(),
            port: 47999,
            ip: Some(Ipv4Addr::new(198, 51, 100, 10)),
        };
        let self_bytes = build_service_response(&self_ann, MDNS_TTL_SECS, 0, None);
        runtime
            .handle_packet(
                &state,
                &self_bytes,
                SocketAddr::from((Ipv4Addr::new(198, 51, 100, 10), MDNS_PORT)),
            )
            .await;
        assert!(state.inner.discovered.lock().unwrap().is_empty());

        // 6. Remote announcement from port 5353 records the peer in LanState.
        runtime
            .handle_packet(
                &state,
                &remote_bytes,
                SocketAddr::from((remote_ip, MDNS_PORT)),
            )
            .await;
        {
            let guard = state.inner.discovered.lock().unwrap();
            assert_eq!(guard.len(), 1);
            let peer = guard.get("198.51.100.20").expect("remote peer recorded");
            assert_eq!(peer.name, "Remote Studio");
            assert_eq!(peer.port, 48123);
            assert_eq!(peer.instance.as_deref(), Some("remote-peer-id-1"));
        }

        // 7. Remote goodbye packet (TTL=0) from port 5353 removes the peer immediately.
        let goodbye_bytes = build_service_response(&remote_ann, 0, 0, None);
        runtime
            .handle_packet(
                &state,
                &goodbye_bytes,
                SocketAddr::from((remote_ip, MDNS_PORT)),
            )
            .await;
        assert!(state.inner.discovered.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sync_interfaces_handles_unjoinable_and_disabled_adapters_cleanly() {
        let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .await
            .expect("bind ephemeral socket");
        let mut runtime = MdnsRuntime::new(sock, 47321);
        let bogus_adapter = adapters::Adapter {
            id: "luid:bogus".to_string(),
            name: "Unavailable NIC".to_string(),
            ip: "203.0.113.1".to_string(),
            prefix: 24,
            speed: 1_000_000_000,
            speed_label: "1 Gbps".to_string(),
            kind: "ethernet".to_string(),
            broadcast: "203.0.113.255".to_string(),
        };
        // Joining multicast on a non-existent local IP fails in the OS, but
        // sync_interfaces swallows the per-adapter error cleanly.
        let changed = runtime
            .sync_interfaces(std::slice::from_ref(&bogus_adapter), &[])
            .await;
        assert!(!changed);
        assert!(runtime.joined_ips.is_empty());

        // Simulate a previously joined + advertised adapter that gets disabled:
        // sync_interfaces must evict it from joined_ips and advertised.
        let simulated_ip = Ipv4Addr::new(203, 0, 113, 1);
        runtime.joined_ips.insert(simulated_ip);
        runtime.advertised.insert(
            Some(simulated_ip),
            ServiceAnnouncement {
                instance_id: runtime.instance_id.clone(),
                device_name: "Test PC".to_string(),
                port: 47321,
                ip: Some(simulated_ip),
            },
        );
        let changed_after_disable = runtime
            .sync_interfaces(&[bogus_adapter], &["luid:bogus".to_string()])
            .await;
        assert!(changed_after_disable);
        assert!(runtime.joined_ips.is_empty());
        assert!(runtime.advertised.is_empty());

        runtime.shutdown().await;
    }

    #[test]
    fn response_relevance_filters_unrelated_mdns_records() {
        let record = |name: &str, rtype: u16, rdata: RData| MdnsRecord {
            name: name.to_string(),
            rtype,
            rclass: DNS_CLASS_IN,
            cache_flush: false,
            ttl: 120,
            rdata,
        };
        let response = |answers: Vec<MdnsRecord>, additionals: Vec<MdnsRecord>| MdnsPacket {
            id: 0,
            is_response: true,
            questions: Vec::new(),
            answers,
            authorities: Vec::new(),
            additionals,
        };
        let cache = MdnsCache::default();

        let unrelated = response(
            vec![
                record(
                    "printer.local",
                    DNS_TYPE_A,
                    RData::A(Ipv4Addr::new(192, 168, 1, 9)),
                ),
                record(
                    SERVICE_TYPE,
                    DNS_TYPE_PTR,
                    RData::Ptr("printer._ipp._tcp.local".to_string()),
                ),
            ],
            vec![
                record(
                    "siphon-printer._ipp._tcp.local",
                    DNS_TYPE_SRV,
                    RData::Srv {
                        priority: 0,
                        weight: 0,
                        port: 631,
                        target: "printer.local".to_string(),
                    },
                ),
                record(
                    "printer.local",
                    DNS_TYPE_A,
                    RData::A(Ipv4Addr::new(192, 168, 1, 9)),
                ),
            ],
        );
        assert!(!response_relevant_to_siphon(&unrelated, &cache));

        let ptr = response(
            vec![record(
                SERVICE_TYPE,
                DNS_TYPE_PTR,
                RData::Ptr("siphon-peer._siphon._tcp.local".to_string()),
            )],
            Vec::new(),
        );
        assert!(response_relevant_to_siphon(&ptr, &cache));

        let srv = response(
            Vec::new(),
            vec![record(
                "siphon-peer._siphon._tcp.local",
                DNS_TYPE_SRV,
                RData::Srv {
                    priority: 0,
                    weight: 0,
                    port: 47321,
                    target: "siphon-peer.local".to_string(),
                },
            )],
        );
        assert!(response_relevant_to_siphon(&srv, &cache));

        let txt = response(
            Vec::new(),
            vec![record(
                "siphon-peer._siphon._tcp.local",
                DNS_TYPE_TXT,
                RData::Txt(vec![("name".to_string(), Some("Peer".to_string()))]),
            )],
        );
        assert!(response_relevant_to_siphon(&txt, &cache));

        let a = response(
            vec![record(
                "siphon-peer.local",
                DNS_TYPE_A,
                RData::A(Ipv4Addr::new(192, 168, 1, 20)),
            )],
            Vec::new(),
        );
        assert!(!response_relevant_to_siphon(&a, &cache));

        let mut cache = MdnsCache::default();
        cache.hosts.insert(
            "siphon-peer.local".to_string(),
            CachedHost {
                ips: Vec::new(),
                updated_at: Instant::now(),
            },
        );
        assert!(response_relevant_to_siphon(&a, &cache));
    }
}
