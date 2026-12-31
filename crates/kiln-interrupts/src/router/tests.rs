//! Tests of the router with its lines.

use super::*;
use crate::{Interrupt, InterruptSignal, RecordingController};

/// Returns a router with the controller that records its interrupts.
fn fixture() -> (Arc<InterruptRouter>, Arc<RecordingController>) {
    let controller = Arc::new(RecordingController::default());
    let router = InterruptRouter::new(Arc::<RecordingController>::clone(&controller));
    (router, controller)
}

fn message(data: u32) -> InterruptMessage {
    InterruptMessage {
        address: 0xfee0_0000,
        data,
        device_id: 0,
    }
}

#[test]
fn an_interrupt_without_an_event_uses_no_line() {
    let (router, controller) = fixture();
    let interrupt = Interrupt::new(&router);
    let signal = interrupt.signal();
    signal.raise();
    assert!(interrupt.is_pending());
    interrupt.connect(message(1)).unwrap();
    assert!(!interrupt.is_pending());
    signal.raise();
    assert_eq!(controller.take_interrupts(), [message(1), message(1)]);
    interrupt.disconnect().unwrap();
    signal.raise();
    interrupt.connect(message(2)).unwrap();
    assert_eq!(controller.take_interrupts(), [message(2)]);
    assert!(signal.event().is_none());
    assert_eq!(controller.route_changes(), 0);
    assert_eq!(router.take_line().unwrap(), Gsi(INTERRUPT_PINS));
}

#[test]
fn a_signal_has_no_effect_after_its_interrupt() {
    let (router, controller) = fixture();
    for has_event in [false, true] {
        let interrupt = Interrupt::new(&router);
        interrupt.connect(message(1)).unwrap();
        let signal = interrupt.signal();
        if has_event {
            InterruptSignal::use_events([&signal]).unwrap();
        }
        drop(interrupt);
        signal.raise();
        assert_eq!(controller.take_interrupts(), []);
    }
}

#[test]
fn an_interrupt_keeps_its_state_when_it_gets_an_event() {
    let (router, controller) = fixture();
    let interrupts = [(); 3].map(|()| Interrupt::new(&router));
    for (data, interrupt) in (1..).zip(&interrupts[..2]) {
        interrupt.connect(message(data)).unwrap();
    }
    // The third interrupt is masked and pending.
    interrupts[2].trigger();
    let signals = interrupts.each_ref().map(Interrupt::signal);
    InterruptSignal::use_events(&signals).unwrap();
    assert_eq!(controller.route_changes(), 1);
    assert_eq!(controller.take_interrupts(), []);
    assert!(interrupts[2].is_pending());
    // The event and the signal raise the same interrupt.
    signals[0].event().unwrap().signal();
    signals[1].raise();
    assert_eq!(controller.take_interrupts(), [message(1), message(2)]);
    interrupts[2].connect(message(3)).unwrap();
    assert_eq!(controller.take_interrupts(), [message(3)]);
    // Another call changes nothing.
    let event = signals[0].event().unwrap();
    InterruptSignal::use_events(&signals).unwrap();
    assert_eq!(controller.route_changes(), 2);
    event.signal();
    assert_eq!(controller.take_interrupts(), [message(1)]);
}

#[test]
fn only_an_interrupt_that_the_hypervisor_does_not_have_is_pending() {
    let (router, controller) = fixture();
    let interrupt = Interrupt::new(&router);
    InterruptSignal::use_events([&interrupt.signal()]).unwrap();
    interrupt.trigger();
    assert!(interrupt.is_pending());
    interrupt.forget_pending();
    assert!(!interrupt.is_pending());
    interrupt.connect(message(1)).unwrap();
    assert_eq!(controller.take_interrupts(), []);
    // The hypervisor watches the event now, so nothing else may take its signal.
    interrupt.trigger();
    assert!(!interrupt.is_pending());
    interrupt.forget_pending();
    assert_eq!(controller.take_interrupts(), [message(1)]);
}

#[test]
fn lines_are_handed_out_once_until_they_are_given_back() {
    let (router, _) = fixture();
    let first = Interrupt::new(&router);
    let second = Interrupt::new(&router);
    InterruptSignal::use_events([&first.signal(), &second.signal()]).unwrap();
    drop(first);
    assert_eq!(router.take_line().unwrap(), Gsi(INTERRUPT_PINS));
    for line in INTERRUPT_PINS + 2..LINE_COUNT {
        assert_eq!(router.take_line().unwrap(), Gsi(line));
    }
    let refused = router.take_line();
    assert!(matches!(refused, Err(InterruptError::NoLineLeft)));
}

#[test]
fn interrupts_work_without_events_if_one_cannot_be_created() {
    let (router, controller) = fixture();
    for line in INTERRUPT_PINS..LINE_COUNT - 1 {
        assert_eq!(router.take_line().unwrap(), Gsi(line));
    }
    let interrupts = [(); 2].map(|()| Interrupt::new(&router));
    let signals = interrupts.each_ref().map(Interrupt::signal);
    interrupts[0].connect(message(1)).unwrap();
    signals[1].raise();
    // The host has a line for only one of them.
    for _ in 0..2 {
        let result = InterruptSignal::use_events(&signals);
        assert!(matches!(result, Err(InterruptError::NoLineLeft)));
    }
    assert!(signals.iter().all(|signal| signal.event().is_none()));
    signals[0].raise();
    interrupts[1].connect(message(2)).unwrap();
    assert_eq!(controller.take_interrupts(), [message(1), message(2)]);
    InterruptSignal::use_events(&signals[..1]).unwrap();
}

#[test]
fn a_pin_has_no_message() {
    let (router, controller) = fixture();
    router.postpone_connections();
    let pin = router.pin(3);
    pin.raise();
    assert_eq!(controller.take_pins(), []);
    router.connect_postponed().unwrap();
    assert_eq!(controller.take_pins(), [3]);
    pin.raise();
    assert_eq!(controller.take_pins(), [3]);
    assert_eq!(controller.route_changes(), 0);
}

#[test]
fn an_event_disconnected_while_connections_are_postponed_keeps_its_route() {
    let (router, controller) = fixture();
    router.postpone_connections();
    let interrupt = Interrupt::new(&router);
    InterruptSignal::use_events([&interrupt.signal()]).unwrap();
    interrupt.connect(message(1)).unwrap();
    interrupt.disconnect().unwrap();
    router.connect_postponed().unwrap();
    interrupt.connect(message(1)).unwrap();
    interrupt.trigger();
    assert_eq!(controller.take_interrupts(), [message(1)]);
}

#[test]
fn postponed_interrupts_are_raised_at_the_end() {
    for has_event in [false, true] {
        let (router, controller) = fixture();
        router.postpone_connections();
        let lines = [(); 3].map(|()| Interrupt::new(&router));
        if has_event {
            let signals = lines.each_ref().map(Interrupt::signal);
            InterruptSignal::use_events(&signals).unwrap();
        }
        for (data, line) in (1..).zip(&lines) {
            line.connect(message(data)).unwrap();
        }
        lines[0].trigger();
        lines[2].trigger();
        // This interrupt is masked before the end of the postponement, and remains pending.
        lines[2].disconnect().unwrap();
        assert_eq!(controller.route_changes(), 0);
        assert_eq!(controller.take_interrupts(), []);
        router.connect_postponed().unwrap();
        assert_eq!(controller.route_changes(), u32::from(has_event));
        assert_eq!(controller.take_interrupts(), [message(1)]);
        lines[1].trigger();
        assert_eq!(controller.take_interrupts(), [message(2)]);
        // From now on, each change takes effect at once.
        lines[2].connect(message(3)).unwrap();
        assert_eq!(controller.take_interrupts(), [message(3)]);
        lines[1].disconnect().unwrap();
        lines[1].trigger();
        assert_eq!(controller.take_interrupts(), []);
    }
}

/// A controller that refuses the first change of the routes.
#[derive(Debug, Default)]
struct RefusingController {
    /// Whether it has refused a change.
    has_refused: Mutex<bool>,
    /// The current routes.
    routes: Mutex<Vec<InterruptRoute>>,
}

impl InterruptController for RefusingController {
    fn raise_interrupt(&self, _message: InterruptMessage) {}

    fn raise_pin(&self, _pin: u32) {}

    fn lines(&self) -> Option<&dyn InterruptLineController> {
        Some(self)
    }
}

impl InterruptLineController for RefusingController {
    fn connect_interrupt(&self, _gsi: Gsi, _event: &Event) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn disconnect_interrupt(&self, _gsi: Gsi, _event: &Event) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn set_interrupt_routes(&self, routes: &[InterruptRoute]) -> Result<(), HypervisorError> {
        if !std::mem::replace(&mut *self.has_refused.lock().unwrap(), true) {
            return Err(HypervisorError::TooManyInterruptRoutes {
                count: routes.len(),
            });
        }
        *self.routes.lock().unwrap() = routes.to_vec();
        Ok(())
    }
}

#[test]
fn a_refused_route_is_set_again() {
    let controller = Arc::new(RefusingController::default());
    let router = InterruptRouter::new(Arc::<RefusingController>::clone(&controller));
    let route = [(router.take_line().unwrap(), message(1))];
    assert!(router.route(route).is_err());
    // The router does not assume that the hypervisor already has this route.
    router.route(route).unwrap();
    let current = controller.routes.lock().unwrap();
    let messages: Vec<_> = current.iter().map(|route| route.message).collect();
    assert_eq!(messages, [message(1)]);
}

/// A controller that cannot convert events into interrupts.
#[derive(Debug, Default)]
struct WithoutLines(RecordingController);

impl InterruptController for WithoutLines {
    fn raise_interrupt(&self, message: InterruptMessage) {
        self.0.raise_interrupt(message);
    }

    fn raise_pin(&self, pin: u32) {
        self.0.raise_pin(pin);
    }

    fn lines(&self) -> Option<&dyn InterruptLineController> {
        None
    }
}

#[test]
fn a_hypervisor_without_lines_raises_messages_and_refuses_events() {
    let controller = Arc::new(WithoutLines::default());
    let router = InterruptRouter::new(Arc::<WithoutLines>::clone(&controller));
    router.postpone_connections();
    let interrupt = Interrupt::new(&router);
    interrupt.connect(message(1)).unwrap();
    router.connect_postponed().unwrap();
    interrupt.signal().raise();
    assert_eq!(controller.0.take_interrupts(), [message(1)]);

    let line = router.take_line().unwrap();
    router.route([(line, message(2))]).unwrap();
    let event = Event::new().unwrap();
    let error = router.connect(line, &event).unwrap_err();
    assert!(error.to_string().contains("interrupts from events"));
}
