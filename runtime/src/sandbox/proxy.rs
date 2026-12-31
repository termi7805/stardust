use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use anyhow::Result;
use stardust_core::Problem;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, lookup_host},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::problem::Because;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINES: usize = 128;

#[derive(Clone, Debug, Default)]
pub struct NetworkPolicy {
    pub host_ips: Vec<IpAddr>,
}

impl NetworkPolicy {
    pub fn is_blocked_ip(&self, ip: IpAddr) -> bool {
        if self.host_ips.contains(&ip) {
            return true;
        }
        match ip {
            IpAddr::V4(v4) => is_blocked_v4(v4),
            IpAddr::V6(v6) => is_blocked_v6(v6, &self.host_ips),
        }
    }

    pub fn is_blocked_host(&self, host: &str) -> bool {
        let host = host.trim();
        if host.is_empty()
            || host.len() > 253
            || host.bytes().any(|b| b <= 0x20 || b == 0x7f)
        {
            return true;
        }
        let lower = host.trim_end_matches('.').to_ascii_lowercase();
        if lower == "localhost"
            || lower.ends_with(".localhost")
            || lower.ends_with(".local")
            || lower.ends_with(".internal")
        {
            return true;
        }
        let unbracketed = lower
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&lower);
        if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            return self.is_blocked_ip(ip);
        }
        false
    }

    pub async fn resolve_allowed(&self, host: &str, port: u16) -> Option<SocketAddr> {
        if port == 0 || self.is_blocked_host(host) {
            return None;
        }
        let unbracketed = host
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host.trim());
        if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            return (!self.is_blocked_ip(ip)).then_some(SocketAddr::new(ip, port));
        }
        let addrs: Vec<SocketAddr> = lookup_host((unbracketed, port)).await.ok()?.collect();
        if addrs.is_empty() || addrs.iter().any(|addr| self.is_blocked_ip(addr.ip())) {
            return None;
        }
        addrs.into_iter().next()
    }
}

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (b & 0xc0) == 64)
        || a >= 224
}

fn is_blocked_v6(ip: Ipv6Addr, host_ips: &[IpAddr]) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return host_ips.contains(&IpAddr::V4(v4)) || is_blocked_v4(v4);
    }
    let segs = ip.segments();
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0 {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            segs[6] as u8,
            (segs[7] >> 8) as u8,
            segs[7] as u8,
        );
        if host_ips.contains(&IpAddr::V4(v4)) || is_blocked_v4(v4) {
            return true;
        }
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
}

pub struct FilteringProxy {
    http_port: u16,
    socks_port: u16,
    cancel: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
}

impl FilteringProxy {
    pub async fn start(policy: NetworkPolicy) -> Result<Self> {
        let http_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .because(Problem::SandboxProxy)?;
        let socks_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .because(Problem::SandboxProxy)?;
        let http_port = http_listener.local_addr().because(Problem::SandboxProxy)?.port();
        let socks_port = socks_listener.local_addr().because(Problem::SandboxProxy)?.port();
        let policy = Arc::new(policy);
        let cancel = CancellationToken::new();

        let http_task = tokio::spawn(serve_http(http_listener, policy.clone(), cancel.clone()));
        let socks_task = tokio::spawn(serve_socks(socks_listener, policy, cancel.clone()));

        Ok(Self {
            http_port,
            socks_port,
            cancel,
            tasks: vec![http_task, socks_task],
        })
    }

    pub fn http_port(&self) -> u16 {
        self.http_port
    }

    pub fn socks_port(&self) -> u16 {
        self.socks_port
    }

    pub fn http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.http_port)
    }

    pub fn socks_url(&self) -> String {
        format!("socks5h://127.0.0.1:{}", self.socks_port)
    }
}

impl Drop for FilteringProxy {
    fn drop(&mut self) {
        self.cancel.cancel();
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn serve_http(listener: TcpListener, policy: Arc<NetworkPolicy>, cancel: CancellationToken) {
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => return,
            res = listener.accept() => res,
        };
        let Ok((stream, _)) = accepted else {
            return;
        };
        let policy = policy.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = handle_http(stream, policy) => {}
            }
        });
    }
}

async fn handle_http(stream: TcpStream, policy: Arc<NetworkPolicy>) {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    let Ok(n) = (&mut reader).take(MAX_HEADER_BYTES as u64).read_line(&mut first).await else {
        return;
    };
    if n == 0 || first.len() >= MAX_HEADER_BYTES {
        return;
    }
    let mut total = first.len();
    let mut headers = Vec::new();
    for _ in 0..MAX_HEADER_LINES {
        let mut line = String::new();
        let Ok(read) = (&mut reader).take((MAX_HEADER_BYTES - total) as u64).read_line(&mut line).await
        else {
            return;
        };
        total += read;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        headers.push(line);
        if total >= MAX_HEADER_BYTES {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\n\r\n").await;
            return;
        }
    }

    let mut parts = first.trim_end_matches(['\r', '\n']).split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        let mut s = reader.into_inner();
        let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        return;
    };

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_host_port(target, 443) else {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        };
        let Some(addr) = policy.resolve_allowed(&host, port).await else {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
            return;
        };
        let Ok(mut upstream) = TcpStream::connect(addr).await else {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
            return;
        };
        let mut client = reader.into_inner();
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    } else {
        let Some((host, port, path)) = parse_http_url(target) else {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        };
        let Some(addr) = policy.resolve_allowed(&host, port).await else {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
            return;
        };
        let Ok(mut upstream) = TcpStream::connect(addr).await else {
            let mut s = reader.into_inner();
            let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
            return;
        };
        let mut req = format!("{method} {path} {version}\r\n");
        let mut has_host = false;
        for h in &headers {
            let lower = h.to_ascii_lowercase();
            if lower.starts_with("proxy-connection:") || lower.starts_with("proxy-authorization:") {
                continue;
            }
            if lower.starts_with("host:") {
                has_host = true;
            }
            req.push_str(h);
        }
        if !has_host {
            req.push_str(&format!("Host: {host}\r\n"));
        }
        req.push_str("\r\n");
        if upstream.write_all(req.as_bytes()).await.is_err() {
            return;
        }
        let buffered = reader.buffer().to_vec();
        let mut client = reader.into_inner();
        if !buffered.is_empty() && upstream.write_all(&buffered).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }
}

async fn serve_socks(listener: TcpListener, policy: Arc<NetworkPolicy>, cancel: CancellationToken) {
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => return,
            res = listener.accept() => res,
        };
        let Ok((stream, _)) = accepted else {
            return;
        };
        let policy = policy.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = handle_socks(stream, policy) => {}
            }
        });
    }
}

async fn handle_socks(mut stream: TcpStream, policy: Arc<NetworkPolicy>) {
    let mut greeting = [0u8; 2];
    if stream.read_exact(&mut greeting).await.is_err() || greeting[0] != 5 {
        return;
    }
    let mut methods = vec![0u8; greeting[1] as usize];
    if stream.read_exact(&mut methods).await.is_err() {
        return;
    }
    if !methods.contains(&0) {
        let _ = stream.write_all(&[5, 0xff]).await;
        return;
    }
    if stream.write_all(&[5, 0]).await.is_err() {
        return;
    }

    let mut head = [0u8; 4];
    if stream.read_exact(&mut head).await.is_err() || head[0] != 5 {
        return;
    }
    if head[1] != 1 {
        let _ = stream.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        return;
    }
    let host = match head[3] {
        1 => {
            let mut buf = [0u8; 4];
            if stream.read_exact(&mut buf).await.is_err() {
                return;
            }
            IpAddr::V4(Ipv4Addr::from(buf)).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            if stream.read_exact(&mut len).await.is_err() {
                return;
            }
            let mut buf = vec![0u8; len[0] as usize];
            if stream.read_exact(&mut buf).await.is_err() {
                return;
            }
            match String::from_utf8(buf) {
                Ok(host) => host,
                Err(_) => return,
            }
        }
        4 => {
            let mut buf = [0u8; 16];
            if stream.read_exact(&mut buf).await.is_err() {
                return;
            }
            IpAddr::V6(Ipv6Addr::from(buf)).to_string()
        }
        _ => {
            let _ = stream.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await;
            return;
        }
    };
    let mut port_buf = [0u8; 2];
    if stream.read_exact(&mut port_buf).await.is_err() {
        return;
    }
    let port = u16::from_be_bytes(port_buf);

    let Some(addr) = policy.resolve_allowed(&host, port).await else {
        let _ = stream.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        return;
    };
    let Ok(mut upstream) = TcpStream::connect(addr).await else {
        let _ = stream.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        return;
    };
    if stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
}

pub fn parse_host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let authority = authority.trim();
    if authority.is_empty() {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after {
            "" => default_port,
            p => p.strip_prefix(':')?.parse().ok()?,
        };
        return (!host.is_empty()).then(|| (host.to_owned(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            let port = port.parse().ok()?;
            (!host.is_empty()).then(|| (host.to_owned(), port))
        }
        _ => Some((authority.to_owned(), default_port)),
    }
}

fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    let (host, port) = parse_host_port(authority, 80)?;
    Some((host, port, path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_blocks_loopback_private_cgnat_metadata_multicast_and_host_ips() {
        let host_pub: IpAddr = "203.0.113.5".parse().unwrap();
        let policy = NetworkPolicy { host_ips: vec![host_pub] };

        for blocked in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "127.0.0.53",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "203.0.113.5",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:203.0.113.5",
            "64:ff9b::127.0.0.1",
        ] {
            let ip: IpAddr = blocked.parse().unwrap();
            assert!(policy.is_blocked_ip(ip), "expected blocked: {blocked}");
        }

        for allowed in ["1.1.1.1", "8.8.8.8", "93.184.216.34", "2606:4700:4700::1111"] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(!policy.is_blocked_ip(ip), "expected allowed: {allowed}");
        }

        for host in ["localhost", "foo.localhost", "printer.local", "meta.internal", "127.0.0.1", "[::1]", ""] {
            assert!(policy.is_blocked_host(host), "expected blocked host: {host}");
        }
        assert!(!policy.is_blocked_host("api.anthropic.com"));
    }

    #[tokio::test]
    async fn proxy_rejects_loopback_and_private_targets_over_http_and_socks5() {
        let victim = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let victim_port = victim.local_addr().unwrap().port();
        let proxy = FilteringProxy::start(NetworkPolicy::default()).await.unwrap();
        assert_eq!(proxy.http_url(), format!("http://127.0.0.1:{}", proxy.http_port()));
        assert_eq!(proxy.socks_url(), format!("socks5h://127.0.0.1:{}", proxy.socks_port()));

        for target in [
            format!("127.0.0.1:{victim_port}"),
            format!("localhost:{victim_port}"),
            format!("[::1]:{victim_port}"),
            "10.0.0.1:80".into(),
            "169.254.169.254:80".into(),
            "192.168.1.1:443".into(),
            "100.64.0.1:80".into(),
        ] {
            let mut client = TcpStream::connect(("127.0.0.1", proxy.http_port())).await.unwrap();
            let req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
            client.write_all(req.as_bytes()).await.unwrap();
            let mut resp = vec![0u8; 64];
            let n = client.read(&mut resp).await.unwrap();
            let text = String::from_utf8_lossy(&resp[..n]);
            assert!(text.starts_with("HTTP/1.1 403"), "{target}: {text}");
        }

        let mut socks = TcpStream::connect(("127.0.0.1", proxy.socks_port())).await.unwrap();
        socks.write_all(&[5, 1, 0]).await.unwrap();
        let mut ack = [0u8; 2];
        socks.read_exact(&mut ack).await.unwrap();
        assert_eq!(ack, [5, 0]);
        let mut req = vec![5, 1, 0, 1, 127, 0, 0, 1];
        req.extend_from_slice(&victim_port.to_be_bytes());
        socks.write_all(&req).await.unwrap();
        let mut reply = [0u8; 10];
        socks.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[1], 2);
    }
}
