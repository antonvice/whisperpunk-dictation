//! Cancellable delivery approved by the controller, isolated from its hotkey loop.
use crate::finish::{Output, Reply};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc, Arc,
};
pub struct Job {
    pub generation: u64,
    pub output: Output,
    pub original: Option<mpsc::Receiver<Result<serde_json::Value, String>>>,
}
pub fn start(active: Arc<AtomicU64>, last: Arc<std::sync::Mutex<String>>) -> (mpsc::Sender<Job>, mpsc::Receiver<Reply>) {
    let (tx, rx) = mpsc::channel::<Job>();
    let (out, replies) = mpsc::channel();
    std::thread::spawn(move || {
        for job in rx {
            if active.load(Ordering::SeqCst) != job.generation {
                continue;
            }
            let result = match job.output {
                Output::Text(text) => {
                    #[cfg(target_os = "macos")]
                    let result =
                        destination(job.original, job.generation, &active).and_then(|original| {
                            // The capture helper rejects secure fields before text can be retained.
                            last.lock().unwrap().clone_from(&text);
                            crate::mac_actions::deliver(
                                &text,
                                &Ok(original),
                                job.generation,
                                &active,
                            )
                        });
                    #[cfg(not(target_os = "macos"))]
                    let result = {
                        let _ = job.original;
                        crate::engine::paste(&text).map(|_| "Pasted".into())
                    };
                    result.map(|message| Output::Delivered { text, message })
                }
                #[cfg(target_os = "macos")]
                Output::Action(candidate) => {
                    let text = candidate.description.clone();
                    crate::mac_actions::execute(candidate, job.generation, &active)
                        .map(|message| Output::Delivered { text, message })
                }
                Output::Delivered { .. } => Err("Dictation already delivered".into()),
                Output::PreviewTabs(_) => Err("Tab previews belong to Punk Bar".into()),
                Output::ShowHelp(_) => Err("Help belongs to the Settings window".into()),
                Output::Spoken(_) => Err("Voice replies belong to the speech worker".into()),
            };
            let _ = out.send(Reply {
                generation: job.generation,
                result,
            });
        }
    });
    (tx, replies)
}

#[cfg(target_os = "macos")]
fn destination(
    original: Option<mpsc::Receiver<Result<serde_json::Value, String>>>,
    generation: u64,
    active: &AtomicU64,
) -> Result<serde_json::Value, String> {
    let original = original.ok_or("No dictation destination captured")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if active.load(Ordering::SeqCst) != generation {
            return Err("Cancelled".into());
        }
        if std::time::Instant::now() >= deadline {
            return Err("Dictation destination timed out. Retry in the intended field.".into());
        }
        match original.recv_timeout(std::time::Duration::from_millis(30)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return Err("Dictation destination check stopped".into()),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn a_failed_paste_preserves_the_take_and_a_rejected_target_cannot_replace_it() {
        let active = Arc::new(AtomicU64::new(1));
        let last = Arc::new(std::sync::Mutex::new(String::new()));
        let (queue, replies) = start(active, last.clone());
        for (text, target) in [
            ("Recover this sentence.", Ok(serde_json::Value::Null)),
            ("Private fixture", Err("Dictation is disabled in password fields.".to_string())),
        ] {
            let (tx, rx) = mpsc::channel();
            tx.send(target).unwrap();
            queue.send(Job {generation: 1, output: Output::Text(text.into()), original: Some(rx)}).unwrap();
            assert!(replies.recv_timeout(Duration::from_secs(8)).unwrap().result.is_err());
            assert_eq!(*last.lock().unwrap(), "Recover this sentence.");
        }
    }

    #[test]
    fn blocked_destination_check_can_be_cancelled_without_blocking_controller() {
        let active = Arc::new(AtomicU64::new(1));
        let cancel = active.clone();
        let (_tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || destination(Some(rx), 1, &cancel));
        let started = Instant::now();
        active.store(2, Ordering::SeqCst);
        assert_eq!(worker.join().unwrap().unwrap_err(), "Cancelled");
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn destination_errors_and_original_identity_survive_async_capture() {
        let (tx, rx) = mpsc::channel();
        let expected = serde_json::json!({"pid":42,"field_id":"editor","input":true});
        tx.send(Ok(expected.clone())).unwrap();
        assert_eq!(
            destination(Some(rx), 1, &AtomicU64::new(1)).unwrap(),
            expected
        );
        let (tx, rx) = mpsc::channel();
        tx.send(Err("Password field".into())).unwrap();
        assert_eq!(
            destination(Some(rx), 1, &AtomicU64::new(1)).unwrap_err(),
            "Password field"
        );
    }
}
