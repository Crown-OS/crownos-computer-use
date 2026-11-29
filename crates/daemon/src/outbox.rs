//! What the serve loop does between requests: broadcast window events, find agents that left,
//! and notice when the compositor connection is gone.

use std::task::{Context, Poll};
use std::time::Duration;

use crownos_window_layer::WindowEvent;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Interval, MissedTickBehavior, interval};

/// An agent that leaves sends no request, so the daemon looks for departed agents this often.
const DEPARTURE_CHECK: Duration = Duration::from_secs(2);

pub(crate) enum Outgoing {
    Window(WindowEvent),
    CheckDepartures,
    CompositorLost,
}

pub(crate) struct Outbox {
    window_events: Option<UnboundedReceiver<WindowEvent>>,
    departure_check: Interval,
}

impl Outbox {
    pub(crate) fn new(window_events: UnboundedReceiver<WindowEvent>) -> Self {
        let mut departure_check = interval(DEPARTURE_CHECK);
        departure_check.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self {
            window_events: Some(window_events),
            departure_check,
        }
    }

    /// The window event channel closes when the Wayland worker stops. That is told one time.
    pub(crate) fn poll(&mut self, context: &mut Context<'_>) -> Poll<Option<Outgoing>> {
        if let Some(window_events) = &mut self.window_events
            && let Poll::Ready(event) = window_events.poll_recv(context)
        {
            return Poll::Ready(Some(event.map_or_else(
                || {
                    self.window_events = None;
                    Outgoing::CompositorLost
                },
                Outgoing::Window,
            )));
        }
        self.departure_check
            .poll_tick(context)
            .map(|_| Some(Outgoing::CheckDepartures))
    }
}
