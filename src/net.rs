//! The network of a koppi. It has none of its own: what it may reach goes through the socket of its
//! questions, to the process outside (`isolate`).

use std::io::{Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::audit::{Answer, Log};
use crate::git;
use crate::http::{self, Body, Head};

/// The port in the koppi of the proxy for HTTPS.
pub const PROXY: u16 = 3128;

/// `host:port`, in small letters. No address of a user or a path is possible.
pub fn target(text: &str) -> Option<(String, u16)> {
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (text, 443),
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let fine = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_';
    (!host.is_empty() && host.len() < 254 && host.chars().all(fine) && port != 0)
        .then_some((host, port))
}

/// Whether `net = [rule]` opens `host`. Without a port it is for the web, 443 and 80. `*.host` has all below
/// `host` and not `host` itself, `*` is all of the internet.
pub fn opens(rule: &str, host: &str, port: u16) -> bool {
    let (name, is_port) = match rule.rsplit_once(':') {
        Some((name, number)) => (name, number.parse() == Ok(port)),
        None => (rule, port == 443 || port == 80),
    };
    let name = name.to_ascii_lowercase();
    is_port
        && match name.strip_prefix('*') {
            Some("") => true,
            Some(end) => end.starts_with('.') && host.len() > end.len() && host.ends_with(end),
            None => name == host,
        }
}

/// Not the computer, the home network or the tailnet: what is there trusts who can reach it.
pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_public_4(v4),
        IpAddr::V6(v6) => {
            let part = v6.segments();
            // All of the internet is in 2000::/3. Some of it has an IPv4 address inside.
            let has_4 = part[0] == 0x2002 || (part[0] == 0x2001 && part[1] == 0);
            part[0] & 0xe000 == 0x2000 && !has_4 && v6 != Ipv6Addr::LOCALHOST
        }
    }
}

fn is_public_4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    let special = v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_documentation()
        || a == 0
        || a >= 224
        // Tailscale and other carriers.
        || (a == 100 && b & 0xc0 == 64)
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && b & 0xfe == 18);
    !special
}

/// Outside: connects to an address of `host` that was checked, and to no other one.
pub fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let all: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("{host}: {err}"))?
        .collect();
    if !all.iter().all(|address| is_public(address.ip())) {
        return Err(format!("{host} is not on the internet"));
    }
    let mut why = format!("{host} has no address");
    for address in all {
        match TcpStream::connect_timeout(&address, Duration::from_secs(10)) {
            Ok(stream) => return Ok(stream),
            Err(err) => why = format!("{host}: {err}"),
        }
    }
    Err(why)
}

/// Copies both ways until both ends are done. `sent` gets the size of each part that goes out.
pub fn join(unix: UnixStream, tcp: TcpStream, sent: impl Fn(u64) + Send + 'static) {
    let _ = unix.set_read_timeout(None);
    let _ = tcp.set_nodelay(true);
    let (Ok(mut from_unix), Ok(mut to_tcp)) = (unix.try_clone(), tcp.try_clone()) else {
        return;
    };
    let there = std::thread::spawn(move || {
        let see = &mut |bytes: &[u8]| sent(bytes.len() as u64);
        let _ = http::copy(&mut from_unix, &mut to_tcp, Body::UntilClose, see);
        let _ = to_tcp.shutdown(Shutdown::Write);
    });
    let (mut from_tcp, mut to_unix) = (tcp, unix);
    let _ = std::io::copy(&mut from_tcp, &mut to_unix);
    let _ = to_unix.shutdown(Shutdown::Write);
    let _ = there.join();
}

/// Copies both ways until `there` is done. An end of `here` goes on as one, and the answers still come.
pub fn pipe(
    mut from_here: impl Read + Send + 'static,
    mut to_here: impl Write,
    there: UnixStream,
) -> std::io::Result<()> {
    there.set_read_timeout(None)?;
    let mut to_there = there.try_clone()?;
    // Not joined: a terminal gives no end.
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from_here, &mut to_there);
        let _ = to_there.shutdown(Shutdown::Write);
    });
    let mut from_there = there;
    let mut part = vec![0; 1 << 16];
    loop {
        let size = from_there.read(&mut part)?;
        if size == 0 {
            return Ok(());
        }
        to_here.write_all(&part[..size])?;
        to_here.flush()?;
    }
}

/// The connection to the model. The log gets what the model says and which tools it calls, from
/// its answers: the koppi can write anything into its questions.
pub fn model(unix: UnixStream, tcp: TcpStream, log: &Arc<Log>) -> Option<()> {
    unix.set_read_timeout(None).ok()?;
    let _ = tcp.set_nodelay(true);
    let (mut from_box, mut to_box) = (unix.try_clone().ok()?, unix.try_clone().ok()?);
    let (mut from_model, mut to_model) = (tcp.try_clone().ok()?, tcp.try_clone().ok()?);
    let (send, methods) = std::sync::mpsc::channel::<String>();
    let there = {
        let log = log.clone();
        std::thread::spawn(move || -> Result<(), String> {
            while let Some(mut head) = Head::read(&mut from_box)? {
                // Else the log could not read the answer.
                head.remove("Accept-Encoding");
                head.headers
                    .push(("Accept-Encoding".into(), "identity".into()));
                let (method, path) = head.words();
                if !path.starts_with("/v1/messages") {
                    log.event("model", json!({ "method": method, "path": path }));
                }
                send.send(method.to_owned())
                    .map_err(|err| err.to_string())?;
                let body = head.request_body()?;
                to_model
                    .write_all(&head.bytes())
                    .map_err(|err| err.to_string())?;
                http::copy(&mut from_box, &mut to_model, body, &mut |_| {})?;
            }
            Ok(())
        })
    };
    let mut here = || -> Result<(), String> {
        while let Some(head) = Head::read(&mut from_model)? {
            let is_early = head.words().1.starts_with('1');
            let method = if is_early {
                String::new()
            } else {
                methods.recv().map_err(|err| err.to_string())?
            };
            let body = head.response_body(&method)?;
            let plain = head
                .get("Content-Encoding")
                .is_none_or(|name| name == "identity");
            if !plain && body != Body::None {
                return Err("the answer of the model cannot be read".into());
            }
            to_box
                .write_all(&head.bytes())
                .map_err(|err| err.to_string())?;
            let mut answer = Answer::new(head.get("Content-Type").unwrap_or_default());
            let mut event = |kind: &str, what| {
                log.event(kind, what);
            };
            let done = http::copy(&mut from_model, &mut to_box, body, &mut |bytes| {
                answer.see(bytes, &mut event)
            });
            answer.end(&mut event);
            done?;
        }
        Ok(())
    };
    if let Err(why) = here() {
        log.event("model", json!({ "broke": why }));
    }
    let _ = unix.shutdown(Shutdown::Both);
    let _ = tcp.shutdown(Shutdown::Both);
    let _ = there.join();
    Some(())
}

/// Inside: a port for each of `models`, where the agent looks for it, and the proxy for HTTPS.
pub fn listen(models: &[u16]) -> Result<(), String> {
    let on = |port: u16| {
        TcpListener::bind(("127.0.0.1", port)).map_err(|err| format!("port {port}: {err}"))
    };
    let proxy = on(PROXY)?;
    for port in models {
        let (port, model) = (*port, on(*port)?);
        std::thread::spawn(move || serve(&model, move |tcp| model_client(tcp, port)));
    }
    let github = on(git::PORT)?;
    std::thread::spawn(move || {
        serve(&github, |tcp| {
            join(outside("github")?, tcp, |_| {});
            Some(())
        })
    });
    std::thread::spawn(move || serve(&proxy, proxy_client));
    Ok(())
}

/// Inside: the ports of the models of an agent that came later. One that is taken leads there already.
pub fn listen_more(models: &[u16]) -> bool {
    let mut has_one = false;
    for port in models {
        let port = *port;
        if let Ok(model) = TcpListener::bind(("127.0.0.1", port)) {
            std::thread::spawn(move || serve(&model, move |tcp| model_client(tcp, port)));
            has_one = true;
        }
    }
    has_one
}

fn serve(listener: &TcpListener, client: impl Fn(TcpStream) -> Option<()> + Copy + Send + 'static) {
    for stream in listener.incoming().flatten() {
        std::thread::spawn(move || client(stream));
    }
}

/// The way out of the koppi: its socket, or port 1 of vsock in a virtual machine, where the socket
/// is only a file.
///
/// It says first which agent asks, for a koppi with more than one. This is only to show the question in the right
/// place: agents of one koppi are not apart.
pub fn way_out() -> std::io::Result<UnixStream> {
    let mut stream = match UnixStream::connect(super::isolate::ASK) {
        Err(err) if Path::new("/dev/vsock").exists() => vsock().map_err(|_| err),
        other => other,
    }?;
    if let Ok(agent) = std::env::var(super::isolate::AGENT) {
        stream.write_all(format!("agent {agent}\n").as_bytes())?;
    }
    Ok(stream)
}

/// A stream of vsock has the same calls as one of Unix.
fn vsock() -> std::io::Result<UnixStream> {
    // SAFETY: the descriptor is new and only here; the address is one of vsock.
    unsafe {
        let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let stream = UnixStream::from_raw_fd(fd);
        let mut address: libc::sockaddr_vm = std::mem::zeroed();
        address.svm_family = libc::AF_VSOCK as libc::sa_family_t;
        address.svm_cid = libc::VMADDR_CID_HOST;
        address.svm_port = 1;
        let size = size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        if libc::connect(fd, (&raw const address).cast(), size) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(stream)
    }
}

pub fn outside(line: &str) -> Option<UnixStream> {
    let mut stream = way_out().ok()?;
    stream.write_all(format!("{line}\n").as_bytes()).ok()?;
    Some(stream)
}

fn model_client(tcp: TcpStream, port: u16) -> Option<()> {
    let mut unix = outside(&format!("model {port}"))?;
    let mut answer = [0];
    unix.read_exact(&mut answer).ok()?;
    (answer[0] == b'y').then(|| join(unix, tcp, |_| {}))
}

fn proxy_client(mut tcp: TcpStream) -> Option<()> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16_384 || tcp.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut words = head.split_whitespace();
    let refused = |tcp: &mut TcpStream, why: &str| {
        let body = format!("koppi: {why}\n");
        let size = body.len();
        let head =
            "HTTP/1.1 403 Closed in this koppi\r\nConnection: close\r\nContent-Type: text/plain";
        tcp.write_all(format!("{head}\r\nContent-Length: {size}\r\n\r\n{body}").as_bytes())
            .ok()
    };
    let (method, address) = (words.next()?, words.next()?);
    // `GET http://host/path HTTP/1.1`, as apt does it: one request for each connection.
    let mut request = None;
    let name = if method == "CONNECT" {
        address.to_owned()
    } else {
        let Some(rest) = address.strip_prefix("http://") else {
            return refused(&mut tcp, "only the web is possible");
        };
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let lines = head.split("\r\n").skip(1).filter(|line| !line.is_empty());
        let own = |line: &&str| {
            let line = line.to_ascii_lowercase();
            !line.starts_with("connection:") && !line.starts_with("proxy-")
        };
        let lines: Vec<&str> = lines.filter(own).collect();
        request = Some(format!(
            "{method} /{path} HTTP/1.1\r\n{}\r\nConnection: close\r\n\r\n",
            lines.join("\r\n")
        ));
        if host.contains(':') {
            host.to_owned()
        } else {
            format!("{host}:80")
        }
    };
    let mut unix = outside(&format!("connect {name}"))?;
    let mut answer = [0];
    unix.read_exact(&mut answer).ok()?;
    if answer[0] != b'y' {
        let mut why = String::new();
        unix.take(1000).read_to_string(&mut why).ok()?;
        return refused(&mut tcp, &why);
    }
    match request {
        Some(request) => unix.write_all(request.as_bytes()).ok()?,
        None => tcp.write_all(b"HTTP/1.1 200 Connected\r\n\r\n").ok()?,
    }
    join(unix, tcp, |_| {});
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_opens_only_what_it_names() {
        let open = |rule, name: &str| {
            let (host, port) = target(name).unwrap();
            opens(rule, &host, port)
        };
        assert!(open("github.com", "GitHub.com:443") && open("github.com", "github.com."));
        assert!(open("*.crates.io", "static.crates.io") && open("*", "example.org"));
        assert!(open("example.org:8443", "example.org:8443"));
        for (rule, name) in [
            ("github.com", "github.com:22"),
            ("github.com", "evilgithub.com"),
            ("github.com", "github.com.evil.org"),
            ("*.crates.io", "crates.io"),
            ("*.crates.io", "evilcrates.io"),
            ("*", "example.org:22"),
            ("example.org:443", "example.org:80"),
        ] {
            assert!(!open(rule, name), "{rule} {name}");
        }
        for wrong in [
            "",
            ":443",
            "a b",
            "user@host",
            "host/path",
            "[::1]:443",
            "host:0",
            "host:x",
        ] {
            assert_eq!(target(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn only_the_internet_is_public() {
        for no in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.169.254",
            "100.114.1.2",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
        ] {
            assert!(!is_public(no.parse().unwrap()), "{no}");
        }
        for yes in ["140.82.121.4", "100.1.2.3", "2606:4700::1111"] {
            assert!(is_public(yes.parse().unwrap()), "{yes}");
        }
    }
}
