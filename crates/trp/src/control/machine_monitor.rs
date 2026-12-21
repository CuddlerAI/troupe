use super::*;
use std::collections::HashSet;
use tokio::time::Instant;
use troupe_contract::config::MachineAddress;
use troupe_contract::domain::{Connection, Machine, MachineSetup};

const DISCONNECTED: Duration = Duration::from_secs(10);
const HEALTH_PERIOD: Duration = Duration::from_secs(300);

async fn recover_control(state: &Rc<RefCell<State>>, id: &str) -> Result<(), Fault> {
    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    let current = state.borrow().store.hc_machine(id)?;
    if let Some(machine) = current
        && machine.hc_machine_id.is_none()
    {
        super::machines::recheck(state, machine).await?;
    }
    Ok(())
}

fn needs_upgrade(machine: &Machine, version: &str, retry_previous_failure: bool) -> bool {
    !matches!(machine.address, MachineAddress::Control {})
        && matches!(machine.connection, Connection::Online)
        && (machine.trp_managed || matches!(machine.setup, MachineSetup::Ready))
        && machine.trp_version.as_deref() != Some(version)
        && (retry_previous_failure || !matches!(machine.setup, MachineSetup::Failed { .. }))
}

async fn refresh_health(
    state: &Rc<RefCell<State>>,
    id: &str,
    periodic: bool,
    version: &str,
    retry_previous_failure: bool,
) -> Result<()> {
    let Some(mut probe) = state.borrow().store.hc_machine(id)? else {
        return Ok(());
    };
    if !periodic && !needs_upgrade(&probe, version, retry_previous_failure) {
        return Ok(());
    }
    let Some(core) = probe.hc_machine_id.clone() else {
        return Ok(());
    };
    let route = (!matches!(probe.address, MachineAddress::Control {})).then_some(core.as_str());
    let epoch = state.borrow().machine_health_epochs.get(id).copied();
    let health = crate::machine::read_health(&mut probe, route).await?;

    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    if state.borrow().machine_health_epochs.get(id).copied() != epoch {
        return Ok(());
    }
    let Some(mut current) = state.borrow().store.hc_machine(id)? else {
        return Ok(());
    };
    if current.hc_machine_id != probe.hc_machine_id {
        return Ok(());
    }
    crate::machine::finish_health(&mut current, route, health).await;
    state.borrow_mut().publish_machine_health(&current)
}

pub(super) fn start(state: Rc<RefCell<State>>) {
    let health_period = if cfg!(feature = "test-support")
        && std::env::var_os("TROUPE_TEST_FAST_MACHINE_HEALTH").is_some()
    {
        Duration::from_secs(1)
    } else {
        HEALTH_PERIOD
    };
    task::spawn_local(async move {
        let mut tick = time::interval(Duration::from_secs(1));
        let mut last_health = Instant::now();
        let version = Rc::new(crate::build_info::version());
        let health_in_flight = Rc::new(RefCell::new(HashSet::<String>::new()));
        let previous_failures: HashSet<_> = state
            .borrow()
            .store
            .hc_machines()
            .unwrap_or_default()
            .into_iter()
            .filter(|m| matches!(m.setup, MachineSetup::Failed { .. }) && m.trp_managed)
            .map(|m| m.id.0)
            .collect();
        let previous_failures = Rc::new(RefCell::new(previous_failures));
        let mut next_control_recovery = Instant::now();
        let in_flight = Rc::new(RefCell::new(HashSet::<String>::new()));
        loop {
            tick.tick().await;
            super::skills::schedule_local(&state);
            let check_health = last_health.elapsed() >= health_period;
            if check_health {
                last_health = Instant::now();
            }
            let machines = match state.borrow().store.hc_machines() {
                Ok(machines) => machines,
                Err(error) => {
                    eprintln!("monitor Machine registrations: {error}");
                    continue;
                }
            };
            for mut machine in machines {
                let id = machine.id.0.clone();
                let Some(core_id) = machine.hc_machine_id.clone() else {
                    if matches!(machine.address, MachineAddress::Control {})
                        && state.borrow().control_machine.is_some()
                        && Instant::now() >= next_control_recovery
                        && in_flight.borrow_mut().insert(id.clone())
                    {
                        next_control_recovery = Instant::now() + DISCONNECTED;
                        let state = state.clone();
                        let pending = in_flight.clone();
                        task::spawn_local(async move {
                            if let Err(error) = recover_control(&state, &id).await {
                                eprintln!("recover local Machine: {}", error.message);
                            }
                            pending.borrow_mut().remove(&id);
                        });
                    }
                    continue;
                };
                let mut s = state.borrow_mut();
                let last = s
                    .last_machine_success
                    .entry(id.clone())
                    .or_insert_with(Instant::now);
                let needs_probe = last.elapsed() >= Duration::from_secs(6);
                if last.elapsed() >= DISCONNECTED
                    && matches!(machine.connection, Connection::Online)
                {
                    machine.connection = Connection::Offline;
                    if let Err(error) = s.publish_machine(&machine) {
                        eprintln!("record offline Machine: {error}");
                    }
                }
                drop(s);
                super::skills::schedule(&state, &machine);
                let retry_previous_failure = previous_failures.borrow().contains(&id);
                let upgrade_due = needs_upgrade(&machine, &version, retry_previous_failure);
                if (check_health || upgrade_due) && health_in_flight.borrow_mut().insert(id.clone())
                {
                    let state = state.clone();
                    let id = id.clone();
                    let pending = health_in_flight.clone();
                    let previous_failures = previous_failures.clone();
                    let version = version.clone();
                    task::spawn_local(async move {
                        if refresh_health(
                            &state,
                            &id,
                            check_health,
                            &version,
                            retry_previous_failure,
                        )
                        .await
                        .is_ok()
                        {
                            previous_failures.borrow_mut().remove(&id);
                        } else {
                            time::sleep(Duration::from_secs(2)).await;
                        }
                        pending.borrow_mut().remove(&id);
                    });
                }
                if !needs_probe || !in_flight.borrow_mut().insert(id.clone()) {
                    continue;
                }
                let state = state.clone();
                let pending = in_flight.clone();
                task::spawn_local(async move {
                    let live = crate::machine::heartbeat(&core_id).await.is_ok();
                    pending.borrow_mut().remove(&id);
                    if !live {
                        return;
                    }
                    let mut s = state.borrow_mut();
                    let Ok(Some(mut m)) = s.store.hc_machine(&id) else {
                        return;
                    };
                    if m.hc_machine_id.as_ref() != Some(&core_id) {
                        return;
                    }
                    s.last_machine_success.insert(id, Instant::now());
                    if !matches!(m.connection, Connection::Online) {
                        m.connection = Connection::Online;
                        if let Err(error) = s.publish_machine(&m) {
                            eprintln!("record online Machine: {error}");
                        }
                    }
                });
            }
        }
    });
}
