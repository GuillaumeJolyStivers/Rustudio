//! Minuteries et descripteurs de fichiers qu'un plugin confie à notre boucle : sous
//! Linux, sa fenêtre n'en a pas d'autre pour vivre. Tout se passe sur le thread de
//! l'interface.

use std::time::{Duration, Instant};

use clap_sys::ext::posix_fd_support::clap_posix_fd_flags;
use clap_sys::id::clap_id;

/// Une image à 60 Hz : plus court serait perdu.
pub(crate) const FASTEST: Duration = Duration::from_millis(16);

#[derive(Clone, Copy)]
struct Timer {
    id: clap_id,
    period: Duration,
    due: Instant,
}

#[derive(Default)]
pub(crate) struct Registered {
    timers: Vec<Timer>,
    next_id: clap_id,
    files: Vec<(i32, clap_posix_fd_flags)>,
}

impl Registered {
    pub fn add_timer(&mut self, period_ms: u32, now: Instant) -> clap_id {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let period = Duration::from_millis(period_ms.into()).max(FASTEST);
        self.timers.push(Timer {
            id,
            period,
            due: now + period,
        });
        id
    }

    pub fn remove_timer(&mut self, id: clap_id) -> bool {
        let count = self.timers.len();
        self.timers.retain(|timer| timer.id != id);
        self.timers.len() < count
    }

    pub fn has_timer(&self, id: clap_id) -> bool {
        self.timers.iter().any(|timer| timer.id == id)
    }

    /// Minuteries échues, repoussées d'une période : un retard ne se rattrape pas.
    pub fn due(&mut self, now: Instant) -> Vec<clap_id> {
        let due = self.timers.iter_mut().filter(|timer| timer.due <= now);
        due.map(|timer| {
            timer.due = now + timer.period;
            timer.id
        })
        .collect()
    }

    pub fn add_file(&mut self, file: i32, flags: clap_posix_fd_flags) -> bool {
        let new = !self.files.iter().any(|(known, _)| *known == file);
        if new {
            self.files.push((file, flags));
        }
        new
    }

    pub fn modify_file(&mut self, file: i32, flags: clap_posix_fd_flags) -> bool {
        let known = self.files.iter_mut().find(|(known, _)| *known == file);
        known.map(|(_, old)| *old = flags).is_some()
    }

    pub fn remove_file(&mut self, file: i32) -> bool {
        let count = self.files.len();
        self.files.retain(|(known, _)| *known != file);
        self.files.len() < count
    }

    #[cfg(unix)]
    pub fn has_file(&self, file: i32) -> bool {
        self.files.iter().any(|(known, _)| *known == file)
    }

    /// Descripteurs prêts, et pour quoi. N'attend pas.
    #[cfg(unix)]
    pub fn ready(&self) -> Vec<(i32, clap_posix_fd_flags)> {
        use clap_sys::ext::posix_fd_support::*;
        let mut polled: Vec<_> = self
            .files
            .iter()
            .map(|(file, flags)| {
                let mut events = 0;
                if flags & CLAP_POSIX_FD_READ != 0 {
                    events |= libc::POLLIN;
                }
                if flags & CLAP_POSIX_FD_WRITE != 0 {
                    events |= libc::POLLOUT;
                }
                libc::pollfd {
                    fd: *file,
                    events,
                    revents: 0,
                }
            })
            .collect();
        if polled.is_empty() {
            return Vec::new();
        }
        // SAFETY: le tableau vit pendant l'appel, et sa longueur est la bonne.
        if unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as _, 0) } <= 0 {
            return Vec::new();
        }
        let ready = polled.iter().map(|file| {
            let mut flags = 0;
            if file.revents & libc::POLLIN != 0 {
                flags |= CLAP_POSIX_FD_READ;
            }
            if file.revents & libc::POLLOUT != 0 {
                flags |= CLAP_POSIX_FD_WRITE;
            }
            if file.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                flags |= CLAP_POSIX_FD_ERROR;
            }
            (file.fd, flags)
        });
        ready.filter(|(_, flags)| *flags != 0).collect()
    }

    /// Temps avant que quelque chose soit à faire.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let timers = self.timers.iter();
        let timers = timers.map(|timer| timer.due.saturating_duration_since(now));
        let files = (!self.files.is_empty()).then_some(FASTEST);
        timers.chain(files).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers_repeat_without_catching_up_and_stop() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut events = Registered::default();
        assert_eq!(events.wait(start), None);
        let slow = events.add_timer(100, start);
        let fast = events.add_timer(1, start);
        assert_ne!(slow, fast);
        assert_eq!(events.wait(start), Some(FASTEST));
        assert!(events.due(after(10)).is_empty());
        assert_eq!(events.due(after(20)), [fast]);
        assert_eq!(events.due(after(1_000)), [slow, fast]);
        assert!(events.due(after(1_001)).is_empty());
        assert!(events.remove_timer(fast) && !events.remove_timer(fast));
        assert!(events.has_timer(slow) && !events.has_timer(fast));
        assert_eq!(events.wait(after(1_050)), Some(Duration::from_millis(50)));
    }

    #[test]
    fn files_are_registered_once() {
        let mut events = Registered::default();
        assert!(events.add_file(5, 1) && !events.add_file(5, 1));
        assert_eq!(events.wait(Instant::now()), Some(FASTEST));
        assert!(events.modify_file(5, 2) && !events.modify_file(6, 2));
        assert!(events.remove_file(5) && !events.remove_file(5));
        assert_eq!(events.wait(Instant::now()), None);
    }

    #[cfg(unix)]
    #[test]
    fn only_a_file_with_something_to_read_is_ready() {
        use clap_sys::ext::posix_fd_support::CLAP_POSIX_FD_READ;
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut near, far) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut events = Registered::default();
        events.add_file(far.as_raw_fd(), CLAP_POSIX_FD_READ);
        assert!(events.ready().is_empty());
        near.write_all(b"x").unwrap();
        assert_eq!(events.ready(), [(far.as_raw_fd(), CLAP_POSIX_FD_READ)]);
    }
}
