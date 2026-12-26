//! The desktop companion, as the player reaches him outside the control
//! socket (D161, D241): a datagram socket he listens on while he is here, in
//! the same folder as the player's own (`pipe.rs`). One left behind by a
//! companion that was killed answers nobody, so it is the answer and not the
//! file that says he is running.

use super::super::pipe;
use std::os::unix::net::UnixDatagram;
use std::path::Path;

fn his() -> String {
    pipe::endpoint(hp_control::COMPANION_LEAVE_EVENT)
}

pub fn ask_to_leave() {
    ask(Path::new(&his()));
}

pub fn is_running() -> bool {
    answers(Path::new(&his()))
}

/// Never waited on: one that has stopped reading takes no more once a few
/// have been sent, and he has been asked by then.
fn ask(at: &Path) {
    if let Ok(s) = UnixDatagram::unbound() {
        let _ = s.set_nonblocking(true);
        let _ = s.send_to(b"leave", at);
    }
}

fn answers(at: &Path) -> bool {
    UnixDatagram::unbound().is_ok_and(|s| s.connect(at).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn he_is_running_while_he_listens_and_hears_that_he_is_to_go() {
        let at = std::env::temp_dir().join(format!("hp-leave-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&at);
        assert!(!answers(&at), "nobody is here");
        ask(&at); // and nobody to ask

        let him = UnixDatagram::bind(&at).unwrap();
        him.set_nonblocking(true).unwrap();
        assert!(answers(&at));
        let mut heard = [0; 16];
        assert!(
            him.recv(&mut heard).is_err(),
            "looking for him says nothing"
        );
        ask(&at);
        assert_eq!(him.recv(&mut heard).unwrap(), 5);

        // One that no longer reads does not hold the player up.
        for _ in 0..2000 {
            ask(&at);
        }
        drop(him);
        assert!(at.exists(), "his socket is left");
        assert!(!answers(&at), "and he is not there");
        std::fs::remove_file(&at).unwrap();
    }
}
