mod http;
use http::{CHUNK, LIMIT};
use wasip2::{
    clocks::monotonic_clock as clock,
    filesystem::{
        preopens,
        types::{Descriptor, DescriptorFlags as Flags},
    },
    io::{
        poll::{Pollable, poll},
        streams::{InputStream, OutputStream},
    },
    sockets::{
        instance_network::instance_network,
        network::{ErrorCode as E, IpAddressFamily, IpSocketAddress, Ipv4SocketAddress},
        tcp::TcpSocket,
        tcp_create_socket::create_tcp_socket,
    },
};
const ACTIVE: usize = 16;
const SECOND: u64 = 1_000_000_000;
const ADMISSIONS_PER_SECOND: usize = 1024;
const PORT: u16 = 18474;

enum Wait {
    Header,
    File,
    Write,
    Drain,
}

struct Connection {
    // Drop children before parents.
    input: InputStream,
    output: OutputStream,
    _socket: TcpSocket,
    source: Option<InputStream>,
    file: Option<Descriptor>,
    wait: Wait,
    bytes: Vec<u8>,
    written: usize,
    left: u64,
    deadline: u64,
}

impl Connection {
    fn new((socket, input, output): (TcpSocket, InputStream, OutputStream)) -> Self {
        Self {
            input,
            output,
            _socket: socket,
            source: None,
            file: None,
            wait: Wait::Header,
            bytes: Vec::new(),
            written: 0,
            left: 0,
            deadline: clock::now() + 2 * SECOND,
        }
    }

    fn subscribe(&self) -> Pollable {
        match self.wait {
            Wait::Header => self.input.subscribe(),
            Wait::File => self.source.as_ref().unwrap().subscribe(),
            Wait::Write | Wait::Drain => self.output.subscribe(),
        }
    }

    fn begin(&mut self, reply: http::Response) -> Option<()> {
        if let Some(file) = reply.file {
            self.source = Some(file.read_via_stream(0).ok()?);
            self.file = Some(file);
            self.left = reply.len;
        }
        self.wait = Wait::Write;
        self.bytes = reply.header;
        self.deadline = clock::now() + 30 * SECOND;
        Some(())
    }

    fn read_chunk(&mut self) -> Option<()> {
        let bytes = self.source.as_ref()?.read(self.left.min(CHUNK)).ok()?;
        if bytes.is_empty() {
            self.wait = Wait::File
        } else {
            self.left -= bytes.len() as u64;
            self.bytes = bytes;
            self.written = 0;
            self.wait = Wait::Write
        }
        Some(())
    }

    fn step(&mut self, root: &Descriptor) -> Option<()> {
        match self.wait {
            Wait::Header => {
                let part = self.input.read((LIMIT - self.bytes.len()) as u64).ok()?;
                let from = self.bytes.len().saturating_sub(3);
                self.bytes.extend(part);
                if let Some(end) = self.bytes[from..].windows(4).position(|v| v == b"\r\n\r\n") {
                    if from + end + 4 != self.bytes.len() {
                        return self.begin(http::error("400 Bad Request"));
                    }
                    return self.begin(http::reply(root, &self.bytes));
                }
                if self.bytes.len() == LIMIT {
                    return self.begin(http::error("431 Request Header Fields Too Large"));
                }
                Some(())
            }
            Wait::File => self.read_chunk(),
            Wait::Write => {
                let capacity = self.output.check_write().ok()? as usize;
                if capacity == 0 {
                    return Some(());
                }
                let end = self.written + capacity.min(self.bytes.len() - self.written);
                self.output.write(&self.bytes[self.written..end]).ok()?;
                self.written = end;
                if end == self.bytes.len() {
                    self.bytes = Vec::new();
                    if self.left > 0 {
                        return self.read_chunk();
                    }
                    self.output.flush().ok()?;
                    self.wait = Wait::Drain;
                }
                Some(())
            }
            Wait::Drain => {
                if self.output.check_write().ok()? == 0 {
                    Some(())
                } else {
                    None
                }
            }
        }
    }
}

fn finish(socket: &TcpSocket, f: impl Fn(&TcpSocket) -> Result<(), E>) {
    loop {
        match f(socket) {
            Ok(()) => return,
            Err(E::WouldBlock) => socket.subscribe().block(),
            Err(e) => panic!("{e:?}"),
        }
    }
}

fn main() {
    let mut dirs = preopens::get_directories();
    assert_eq!(dirs.len(), 1);
    let (root, label) = dirs.pop().unwrap();
    assert_eq!(label, "workspace/public");
    let flags = root.get_flags().expect("preopen flags unavailable");
    // Stock Fungi grants MUTATE_DIRECTORY. This guest only requests reads.
    assert!(flags.contains(Flags::READ), "readable site root required");
    if flags.intersects(Flags::WRITE | Flags::MUTATE_DIRECTORY) {
        eprintln!("static-site: preopen permits mutation; HTTP serves GET/HEAD only");
    }
    let network = instance_network();
    let listener = create_tcp_socket(IpAddressFamily::Ipv4).unwrap();
    listener.set_listen_backlog_size(64).unwrap();
    listener
        .start_bind(
            &network,
            IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: PORT,
                address: (127, 0, 0, 1),
            }),
        )
        .unwrap();
    finish(&listener, TcpSocket::finish_bind);
    listener.start_listen().unwrap();
    finish(&listener, TcpSocket::finish_listen);
    let mut clients: Vec<Connection> = Vec::with_capacity(ACTIVE);
    let mut reset = clock::now() + SECOND;
    let mut quota = ADMISSIONS_PER_SECOND;
    let mut retry = 0;
    loop {
        let now = clock::now();
        if now >= reset {
            quota = ADMISSIONS_PER_SECOND;
            reset = now + SECOND
        }
        clients.retain(|c| c.deadline > now);
        let accept = clients.len() < ACTIVE && quota > 0 && now >= retry;
        let mut events: Vec<_> = clients.iter().map(Connection::subscribe).collect();
        let n = clients.len();
        if accept {
            events.push(listener.subscribe())
        }
        if let Some(deadline) = clients
            .iter()
            .map(|c| c.deadline)
            .chain((quota == 0).then_some(reset))
            .chain((now < retry).then_some(retry))
            .min()
        {
            events.push(clock::subscribe_instant(deadline))
        }
        // Pollables borrow their resources. Drop them before removing clients.
        let ready = poll(&events.iter().collect::<Vec<_>>());
        drop(events);
        // Reverse order keeps the remaining indices valid across swap_remove.
        for i in (0..n).rev() {
            if ready.contains(&(i as u32))
                && (clients[i].deadline <= clock::now() || clients[i].step(&root).is_none())
            {
                clients.swap_remove(i);
            }
        }
        if accept && ready.contains(&(n as u32)) {
            while clients.len() < ACTIVE && quota > 0 {
                match listener.accept() {
                    Ok(c) => {
                        clients.push(Connection::new(c));
                        quota -= 1
                    }
                    Err(E::WouldBlock) => break,
                    Err(E::ConnectionAborted | E::ConnectionReset) => break,
                    Err(_) => {
                        retry = clock::now() + 100_000_000;
                        break;
                    }
                }
            }
        }
    }
}
