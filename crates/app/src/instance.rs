//! Tek kopya: kilit dosyası sahibi bir yerel port dinler; ikinci kopya "göster" deyip çıkar.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const SHOW: &[u8] = b"venhall:show";

pub struct Instance {
    _lock: File,
    listener: TcpListener,
}

pub enum Acquire {
    Primary(Instance),
    /// Başka kopya çalışıyor ve öne getirildi.
    Secondary,
}

pub fn acquire(dir: &Path) -> io::Result<Acquire> {
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("instance.lock"))?;
    let port_file = dir.join("instance.port");
    if lock.try_lock().is_err() {
        if let Some(port) = fs::read_to_string(&port_file)
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
            && let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        {
            let _ = stream.write_all(SHOW);
        }
        return Ok(Acquire::Secondary);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    fs::write(&port_file, listener.local_addr()?.port().to_string())?;
    Ok(Acquire::Primary(Instance {
        _lock: lock,
        listener,
    }))
}

impl Instance {
    /// Her "göster" isteğinde `show` çağrılır. İş parçacığı bağlantı gelene dek uyur.
    pub fn watch(self, show: impl Fn() + Send + 'static) -> io::Result<File> {
        let lock = self._lock.try_clone()?;
        std::thread::Builder::new()
            .name("venhall-instance".into())
            .spawn(move || {
                for mut stream in self.listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let mut buf = [0u8; SHOW.len()];
                    if stream.read_exact(&mut buf).is_ok() && buf == SHOW {
                        show();
                    }
                }
            })?;
        Ok(lock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn second_instance_wakes_the_first() {
        let dir = std::env::temp_dir().join(format!("venhall-instance-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let Acquire::Primary(first) = acquire(&dir).unwrap() else {
            panic!("ilk kopya birincil olmalı")
        };
        let (tx, rx) = mpsc::channel();
        let _lock = first.watch(move || tx.send(()).unwrap()).unwrap();
        assert!(matches!(acquire(&dir).unwrap(), Acquire::Secondary));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
