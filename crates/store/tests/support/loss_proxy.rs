#![allow(dead_code)]
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use store::{RedisPoolConfig, RedisStore};

#[derive(Default)]
struct Fault {
    command: Vec<u8>,
    remaining: usize,
    hits: usize,
    delay: Duration,
    generations: Vec<Vec<u8>>,
}

/// One RESP frame, including nested RESP3 maps in the HELLO reply. Lua and
/// replication run on real Redis; the proxy only discards selected replies.
fn frame(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if reader.read_until(b'\n', &mut bytes)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let length = || -> io::Result<usize> {
        std::str::from_utf8(&bytes[1..bytes.len() - 2])
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    };
    match bytes[0] {
        b'$' | b'!' | b'=' if bytes[1] != b'-' => {
            let size = length()?;
            let start = bytes.len();
            bytes.resize(start + size + 2, 0);
            reader.read_exact(&mut bytes[start..])?;
        }
        b'*' | b'~' | b'>' | b'%' | b'|' if bytes[1] != b'-' => {
            let count = length()?
                * if matches!(bytes[0], b'%' | b'|') {
                    2
                } else {
                    1
                };
            for _ in 0..count {
                bytes.extend(frame(reader)?);
            }
        }
        _ => {}
    }
    Ok(bytes)
}

pub(crate) struct LossProxy {
    port: u16,
    fault: Arc<Mutex<Fault>>,
    sockets: Arc<Mutex<Option<Vec<TcpStream>>>>,
    listener: Option<std::thread::JoinHandle<()>>,
}

impl LossProxy {
    pub(crate) fn new(info: &redis::ConnectionInfo) -> io::Result<Self> {
        let redis::ConnectionAddr::Tcp(host, port) = info.addr() else {
            panic!("the recovery fixture must use a local TCP Redis server");
        };
        let address = (host.clone(), *port);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let fault = Arc::new(Mutex::new(Fault::default()));
        let sockets = Arc::new(Mutex::new(Some(Vec::new())));
        let thread_fault = fault.clone();
        let thread_sockets = sockets.clone();
        let thread = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while thread_sockets.lock().unwrap().is_some() {
                let Ok((client, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let upstream = TcpStream::connect((&*address.0, address.1)).unwrap();
                client.set_nonblocking(false).unwrap();
                client.set_nodelay(true).unwrap();
                upstream.set_nodelay(true).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                upstream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                {
                    let mut sockets = thread_sockets.lock().unwrap();
                    let Some(sockets) = sockets.as_mut() else {
                        break;
                    };
                    sockets.extend([client.try_clone().unwrap(), upstream.try_clone().unwrap()]);
                }
                let fault = thread_fault.clone();
                workers.push(std::thread::spawn(move || {
                    let mut client = BufReader::new(client);
                    let mut upstream = BufReader::new(upstream);
                    while let Ok(request) = frame(&mut client) {
                        if upstream.get_mut().write_all(&request).is_err() {
                            break;
                        }
                        let Ok(reply) = frame(&mut upstream) else {
                            break;
                        };
                        let value = redis::parse_redis_value(&request).unwrap();
                        let args: Vec<Vec<u8>> = redis::from_redis_value(value).unwrap();
                        let drop_reply = {
                            let mut fault = fault.lock().unwrap();
                            if args[0] == fault.command
                                && let Some(position) =
                                    args.iter().position(|arg| arg == b"persist")
                            {
                                fault.generations.push(args[position + 1].clone());
                            }
                            if args[0] == fault.command && fault.remaining > 0 {
                                fault.remaining -= 1;
                                fault.hits += 1;
                                true
                            } else {
                                false
                            }
                        };
                        if drop_reply {
                            std::thread::sleep(fault.lock().unwrap().delay);
                        }
                        if drop_reply || client.get_mut().write_all(&reply).is_err() {
                            break;
                        }
                    }
                    let _ = client.get_ref().shutdown(Shutdown::Both);
                    let _ = upstream.get_ref().shutdown(Shutdown::Both);
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
        });
        Ok(Self {
            port,
            fault,
            sockets,
            listener: Some(thread),
        })
    }

    pub(crate) fn arm(&self, command: &str, remaining: usize) {
        *self.fault.lock().unwrap() = Fault {
            command: command.as_bytes().to_vec(),
            remaining,
            hits: 0,
            delay: Duration::ZERO,
            generations: Vec::new(),
        };
    }

    pub(crate) fn delay(&self, delay: Duration) {
        self.fault.lock().unwrap().delay = delay;
    }
    pub(crate) fn port(&self) -> u16 {
        self.port
    }
    pub(crate) fn generations(&self) -> Vec<Vec<u8>> {
        self.fault.lock().unwrap().generations.clone()
    }

    pub(crate) fn hits(&self) -> usize {
        self.fault.lock().unwrap().hits
    }

    pub(crate) fn store(&self, info: &redis::ConnectionInfo) -> RedisStore {
        let info = info
            .clone()
            .set_addr(redis::ConnectionAddr::Tcp("127.0.0.1".into(), self.port));
        RedisStore::with_client(redis::Client::open(info).unwrap(), RedisPoolConfig::new(1))
            .unwrap()
            .with_key_prefix("tenant:")
    }
}

impl Drop for LossProxy {
    fn drop(&mut self) {
        for socket in self.sockets.lock().unwrap().take().unwrap() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.listener.take().unwrap().join().unwrap();
    }
}
