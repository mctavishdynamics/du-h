//! The window hears from the daemon that something changed, and then asks at
//! once. It also asks at its intervals, so an event that does not come costs
//! some seconds and nothing else.

use std::future::Future;
use std::pin::pin;
use std::task::Poll;

use drive_daemon::events::Events;
use futures_channel::mpsc::{Receiver, channel};

use super::*;

/// How long a daemon that sent no events is left alone.
const AGAIN: Duration = Duration::from_secs(5);

/// Something changed since the last time. Many events are one of these.
pub(super) fn listen(paths: Arc<Paths>) -> Receiver<()> {
    let (mut tx, rx) = channel(0);
    // Without a thread the window only asks at its intervals.
    let _ = std::thread::Builder::new().name("events".into()).spawn(move || {
        while !tx.is_closed() {
            for event in Events::open(&paths).into_iter().flatten() {
                // A full channel says it already.
                if event.is_err() || tx.try_send(()).is_err_and(|e| e.is_disconnected()) {
                    break;
                }
            }
            std::thread::sleep(AGAIN);
        }
    });
    rx
}

/// Waits for the timer or for an event, whichever is first, and says whether
/// it was an event.
pub(super) async fn first(timer: impl Future<Output = ()>, events: &mut Receiver<()>) -> bool {
    let (mut timer, mut event) = (pin!(timer), pin!(events.recv()));
    std::future::poll_fn(|cx| match (event.as_mut().poll(cx), timer.as_mut().poll(cx)) {
        (Poll::Ready(Ok(())), _) => Poll::Ready(true),
        (_, Poll::Ready(())) => Poll::Ready(false),
        _ => Poll::Pending,
    })
    .await
}
