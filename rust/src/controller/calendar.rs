// SPDX-License-Identifier: AGPL-3.0-only

//! Keeps each screen on what its program says, without replaying what it missed.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use tokio::sync::{Notify, oneshot};
use tokio::task::{Id, JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::storage::schedules::{Program, Screen, SwitchedOff};

use super::displays::DisplayError;
use super::orders::{Order, ScreenOrders, blocking};

/// The clock may be corrected, and the machine may sleep.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_secs(5);

pub struct Calendar {
    stop: oneshot::Sender<()>,
    worker: JoinHandle<()>,
}

impl Calendar {
    /// `changed` tells that someone changed a schedule.
    pub fn start(orders: ScreenOrders, changed: Arc<Notify>) -> Self {
        let (stop, stopping) = oneshot::channel();
        Self {
            stop,
            worker: tokio::spawn(run(Arc::new(orders), changed, stopping)),
        }
    }

    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.worker.await;
    }
}

/// When the program changes next, and the code of what went wrong.
type Outcome = (Option<Timestamp>, Result<(), String>);

/// When a screen is looked at again.
struct Look {
    at: Instant,
    retry: Duration,
    running: Option<Id>,
    /// Its schedule changed during the current look.
    again: bool,
}

async fn run(orders: Arc<ScreenOrders>, changed: Arc<Notify>, mut stopping: oneshot::Receiver<()>) {
    let mut looks: HashMap<Screen, Look> = HashMap::new();
    let mut running = JoinSet::new();
    loop {
        let schedules = orders.schedules.clone();
        // A database that cannot be read now keeps the screens known so far.
        if let Ok(screens) = blocking(move || Ok(schedules.screens()?)).await {
            looks.retain(|screen, look| look.running.is_some() || screens.contains(screen));
            for screen in screens {
                looks.entry(screen).or_insert_with(|| Look {
                    at: Instant::now(),
                    retry: Duration::ZERO,
                    running: None,
                    again: false,
                });
            }
        }
        let now = Instant::now();
        for (screen, look) in &mut looks {
            if look.running.is_none() && look.at <= now {
                let (orders, screen) = (Arc::clone(&orders), screen.clone());
                let task =
                    running.spawn(async move { follow(&orders, &screen, Timestamp::now()).await });
                look.running = Some(task.id());
            }
        }
        let next = looks
            .values()
            .filter(|look| look.running.is_none())
            .map(|look| look.at)
            .min()
            .map_or(now + LONGEST_WAIT, |at| at.min(now + LONGEST_WAIT));
        tokio::select! {
            biased;
            _ = &mut stopping => return,
            Some(done) = running.join_next_with_id(), if !running.is_empty() => {
                let (task, outcome) = match done {
                    Ok(done) => done,
                    Err(error) => (error.id(), (None, Err("interrupted".to_owned()))),
                };
                if let Some((screen, look)) =
                    looks.iter_mut().find(|(_, look)| look.running == Some(task))
                {
                    look.finish(screen, outcome);
                }
            }
            () = changed.notified() => {
                for look in looks.values_mut() {
                    look.at = now;
                    look.again = look.running.is_some();
                }
            }
            () = tokio::time::sleep_until(next) => {}
        }
    }
}

impl Look {
    fn finish(&mut self, screen: &Screen, (next, sent): Outcome) {
        self.running = None;
        let next = next.map_or(LONGEST_WAIT, |next| {
            Duration::try_from(next.duration_since(Timestamp::now())).unwrap_or_default()
        });
        let wait = match sent {
            Ok(()) => {
                self.retry = Duration::ZERO;
                LONGEST_WAIT
            }
            Err(code) => {
                if self.retry.is_zero() {
                    eprintln!("Schedule: display {} is not up to date: {code}", screen.id);
                }
                self.retry = (self.retry * 2).clamp(FIRST_RETRY, LONGEST_WAIT);
                self.retry
            }
        };
        let now = Instant::now();
        self.at = if std::mem::take(&mut self.again) {
            now
        } else {
            now + wait.min(next)
        };
    }
}

/// Send what is missing.
async fn follow(orders: &ScreenOrders, screen: &Screen, now: Timestamp) -> Outcome {
    let _turn = orders.turns.take(&screen.id).await;
    let program = match program(orders, screen, now).await {
        Ok(Some(program)) => program,
        Ok(None) => return (None, Ok(())),
        Err(error) => return (None, Err(error.code)),
    };
    let sent = send_missing(orders, screen, &program, now).await;
    let schedule = &program.schedule;
    let next = match sent {
        Ok(()) => program.next_change(now),
        // A new turn is no reason to insist.
        Err(_) => schedule.next_change(now),
    };
    let next = next.into_iter().chain(schedule.next_refresh(now)).min();
    (next, sent.map_err(|error| error.code))
}

async fn program(
    orders: &ScreenOrders,
    screen: &Screen,
    now: Timestamp,
) -> Result<Option<Program>, DisplayError> {
    let schedules = orders.schedules.clone();
    let target = screen.clone();
    blocking(move || {
        let program = schedules.program(&target)?;
        // Once over, a manual change must not come back when a slot is deleted.
        if program
            .as_ref()
            .is_some_and(|program| program.manual.is_some() && program.manual_at(now).is_none())
        {
            schedules.resume_program(&target)?;
        }
        Ok(program)
    })
    .await
}

async fn send_missing(
    orders: &ScreenOrders,
    screen: &Screen,
    program: &Program,
    now: Timestamp,
) -> Result<(), DisplayError> {
    let missed_refresh = program
        .schedule
        .last_refresh(now)
        .is_some_and(|due| program.refreshed_at.is_none_or(|done| done < due));
    let power = program.power_at(now);
    let mut loaded = missed_refresh;
    if power == Some("off") {
        // Someone who switched it off has already been obeyed.
        let done = program.switched_off == SwitchedOff::Done && program.power == "off";
        if program.manual_power_at(now).is_none() && !done {
            // Said first: it must come back on even if the schedule changes meanwhile.
            set_switched_off(orders, screen, SwitchedOff::Asked).await?;
            give(orders, screen, program, "power", "off").await?;
            set_switched_off(orders, screen, SwitchedOff::Done).await?;
        }
    } else {
        // The page comes before the power: the previous one is not seen again.
        let page = program.page_at(now);
        if page != program.url {
            let action = if page.is_empty() { "reset" } else { "url" };
            give(orders, screen, program, action, page).await?;
            loaded = true;
        } else if missed_refresh && program.power == "on" {
            give(orders, screen, program, "refresh", "").await?;
        }
        if power == Some("on") {
            // What is stored may be wrong: the answer to an earlier order may be lost.
            let was_off = program.switched_off != SwitchedOff::No;
            if was_off || program.power != "on" {
                give(orders, screen, program, "power", "on").await?;
            }
            if was_off {
                set_switched_off(orders, screen, SwitchedOff::No).await?;
            }
        }
    }
    if loaded && !program.schedule.refreshes.is_empty() {
        let (schedules, target) = (orders.schedules.clone(), screen.clone());
        blocking(move || Ok(schedules.page_loaded(&target, now)?)).await?;
    }
    Ok(())
}

async fn give(
    orders: &ScreenOrders,
    screen: &Screen,
    program: &Program,
    action: &str,
    value: &str,
) -> Result<(), DisplayError> {
    let order = Order {
        workspace: screen.workspace.clone(),
        display_id: screen.id.clone(),
        action: action.to_owned(),
        value: value.to_owned(),
    };
    match orders.deliver(order, &program.transport).await {
        // This screen never will: asking again would not help.
        Err(error)
            if matches!(action, "refresh" | "power") && error.code == "capability_missing" =>
        {
            Ok(())
        }
        sent => sent.map(drop),
    }
}

async fn set_switched_off(
    orders: &ScreenOrders,
    screen: &Screen,
    switched_off: SwitchedOff,
) -> Result<(), DisplayError> {
    let (schedules, target) = (orders.schedules.clone(), screen.clone());
    blocking(move || Ok(schedules.set_switched_off(&target, switched_off)?)).await
}

#[cfg(test)]
mod tests;
