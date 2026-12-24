use super::*;
use troupe_contract::{
    config::MachineAddress,
    domain::{Connection, Machine},
};

impl State {
    pub(super) fn publish_machine_health(&mut self, machine: &Machine) -> Result<()> {
        self.publish_machine(machine)?;
        *self
            .machine_health_epochs
            .entry(machine.id.0.clone())
            .or_default() += 1;
        if matches!(machine.connection, Connection::Online) {
            self.last_machine_success
                .insert(machine.id.0.clone(), time::Instant::now());
        }
        Ok(())
    }

    fn delete_machine(&mut self, id: &MachineId) -> Result<()> {
        self.store.delete_machine(id.clone())?;
        self.machine_health_epochs.remove(&id.0);
        self.last_machine_success.remove(&id.0);
        Ok(())
    }
}

impl Client {
    pub(super) async fn machine_request(
        &self,
        method: &str,
        req: &Value,
    ) -> std::result::Result<Value, Fault> {
        use crate::machine;
        use troupe_contract::{
            config::MachineConfig,
            ids::MachineId,
            params::{ById, Install, NewMachine, SyncSkills, TestModelParams, Update},
        };
        let skill_machine = match method {
            "machine.syncSkills" => Some(params::<SyncSkills>(req)?.machine_id),
            "machine.delete" => {
                Some(params::<troupe_contract::params::RemoveRegistration<MachineId>>(req)?.id)
            }
            _ => None,
        };
        let skill_core = match &skill_machine {
            Some(id) => internal(crate::db::machine_core(&self.state.borrow().store.db, id))?,
            None => None,
        };
        let skill_lock = skill_core
            .as_ref()
            .map(|core| self.state.borrow().skill_sync.operations.for_key(core));
        let skills = match (&skill_core, &skill_lock) {
            (Some(core), Some(lock)) => Some(super::skills::SyncLock::lock(core, lock).await),
            _ => None,
        };
        let lock = self.state.borrow().machine_operations.clone();
        let _guard = if matches!(
            method,
            "machine.get" | "machine.list" | "machine.listSshConfig" | "machine.testModel"
        ) {
            None
        } else {
            Some(lock.lock().await)
        };
        if method == "machine.listSshConfig" {
            let _: Empty = params(req)?;
            return Ok(json!(internal(machine::list_ssh_config())?));
        }
        let machines = internal(self.state.borrow().store.machines())?;
        if let Some(id) = skill_machine
            && let Some(m) = machines.iter().find(|m| m.id == id)
            && m.hc_machine_id != skill_core
        {
            return Err((-32602, "Machine identity changed. Try again.").into());
        }
        let find = |machines: Vec<troupe_contract::domain::Machine>, id: MachineId| {
            machines
                .into_iter()
                .find(|m| m.id.0 == id.0)
                .ok_or((-32602, "Unknown Machine"))
        };
        let machine = match method {
            "machine.list" => {
                let _: Empty = params(req)?;
                return Ok(json!(machines));
            }
            "machine.get" => return Ok(json!(find(machines, params::<ById<MachineId>>(req)?.id)?)),
            "machine.testModel" => {
                let input: TestModelParams = params(req)?;
                let flags =
                    crate::config::cli_flags::validate(&input.cli, &input.model, &input.flags)?;
                let model = input.model.trim();
                if !machine::health::valid_model_id(model) {
                    return Err((-32602, "Invalid model name").into());
                }
                let m = find(machines, input.machine_id)?;
                if !matches!(m.connection, troupe_contract::domain::Connection::Online) {
                    return Err((-32602, "Machine offline").into());
                }
                let core = m
                    .hc_machine_id
                    .as_deref()
                    .ok_or((-32602, "Machine has no hc identity"))?;
                let route = match m.address {
                    MachineAddress::Control {} => None,
                    _ => Some(machine::route_for(core).await),
                };
                let result = machine::health::test_model(
                    route.as_deref(),
                    &input.cli,
                    model,
                    input.reasoning.as_deref(),
                    flags,
                )
                .await;
                return Ok(json!(result));
            }
            "machine.create" => {
                let input: NewMachine = params(req)?;
                if let MachineAddress::Desktop { client_id } = &input.address {
                    if self.hello.as_ref().map(|h| &h.client_id) != Some(client_id) {
                        return Err((
                            -32602,
                            "Only the requesting desktop can connect as a Machine",
                        )
                            .into());
                    }
                    if let Some((known, _)) =
                        internal(self.state.borrow().store.desktop(client_id))?
                    {
                        return Ok(json!(known));
                    }
                    let id = internal(self.state.borrow().store.new_machine_id())?;
                    let route = format!("desk-{}", &id.0["machine:".len()..][..12]);
                    let client = client_id.clone();
                    let mut added = machine::new(id, input);
                    internal(
                        self.state
                            .borrow_mut()
                            .store
                            .add_desktop(&client, &added, &route),
                    )?;
                    if !register_desktop(&self.state, &client, &mut added).await? {
                        return Ok(json!(added));
                    }
                    added
                } else {
                    if let MachineAddress::Ssh { host } = &input.address
                        && !machine::valid_host(host)
                    {
                        return Err((-32602, "Invalid SSH host").into());
                    }
                    if let Some(known) = machines.iter().find(|m| m.address == input.address) {
                        return Ok(json!(known));
                    }
                    let id = internal(self.state.borrow().store.new_machine_id())?;
                    let mut added = machine::new(id, input);
                    refresh(&self.state, &mut added, &[]).await?;
                    added
                }
            }
            "machine.update" => {
                let input: Update<MachineId, MachineConfig> = params(req)?;
                let mut m = find(machines, input.id)?;
                m.config = input.config;
                m
            }
            "machine.check" => {
                let m = find(machines, params::<ById<MachineId>>(req)?.id)?;
                return recheck(&self.state, m).await;
            }
            "machine.install" => {
                let input: Install = params(req)?;
                let mut m = find(machines, input.machine_id)?;
                if !machine::requested_tools(&m, &input.tools) {
                    return Err((-32602, "Tools do not match pending confirmation").into());
                }
                if matches!(m.address, MachineAddress::Desktop { .. })
                    && input
                        .tools
                        .iter()
                        .any(|t| matches!(t, troupe_contract::domain::Tool::Hc))
                {
                    return Err((-32602, "The client installs hc on the desktop").into());
                }
                refresh(&self.state, &mut m, &input.tools).await?;
                m
            }
            "machine.syncSkills" => {
                let input: SyncSkills = params(req)?;
                let mut m = find(machines, input.machine_id)?;
                {
                    let mut state = self.state.borrow_mut();
                    state.read_config()?;
                    state.accepted.clone().run(
                        crate::config::Kind::MachineProfile,
                        "get",
                        &json!({"id": input.profile_id}),
                    )?;
                    m.config.profile_id = Some(input.profile_id);
                    internal(state.publish_machine(&m))?;
                    let catalog = state.accepted.clone();
                    state.publish_config(catalog)?;
                }
                drop(_guard);
                super::skills::sync_now(&self.state, &m, skills.as_ref()).await?;
                return Ok(json!(m));
            }
            "machine.delete" => {
                let input: troupe_contract::params::RemoveRegistration<MachineId> = params(req)?;
                let m = find(machines, input.id)?;
                if let MachineAddress::Desktop { client_id } = &m.address {
                    let client = client_id.clone();
                    return delete_desktop(&self.state, &m, &client, input.confirm_oauth).await;
                }
                let caches = super::sessions::repository_sync::CacheRemoval::check(
                    &self.state,
                    &m.id.0,
                    (!input.confirm_oauth).then_some(&m),
                )
                .await?;
                let cleaned =
                    super::sessions::cleanup_plugin_machine(&self.state, &m, input.confirm_oauth)
                        .await?;
                caches.remove(&self.state).await?;
                let removal = if cleaned {
                    let removal = super::skills::remove(&m).await?;
                    if matches!(m.address, MachineAddress::Ssh { .. })
                        && let Some(core) = &m.hc_machine_id
                    {
                        internal(machine::remove_route(core).await)?;
                    }
                    removal
                } else {
                    super::skills::offline_removal()
                };
                let mut state = self.state.borrow_mut();
                internal(state.delete_machine(&m.id))?;
                super::skills::forget(&mut state, &m.id.0)?;
                if matches!(m.address, MachineAddress::Control {})
                    && let Some(core) = &m.hc_machine_id
                {
                    super::skills::forget(&mut state, &format!("machine:{core}"))?;
                }
                let catalog = state.accepted.clone();
                state.publish_config(catalog)?;
                return Ok(serde_json::to_value(removal).map_err(anyhow::Error::from)?);
            }
            _ => return Err((-32601, "Method not implemented").into()),
        };
        record_machine(&mut self.state.borrow_mut(), machine, method)
    }
}

pub(super) async fn recheck(
    state: &Rc<RefCell<State>>,
    mut machine: Machine,
) -> std::result::Result<Value, Fault> {
    refresh(state, &mut machine, &[]).await?;
    record_machine(&mut state.borrow_mut(), machine, "machine.check")
}

fn record_machine(
    state: &mut State,
    machine: Machine,
    method: &str,
) -> std::result::Result<Value, Fault> {
    if matches!(
        machine.address,
        MachineAddress::Ssh { .. } | MachineAddress::Control {}
    ) && let Some(core) = &machine.hc_machine_id
        && let Some(known) = internal(state.store.machines())?
            .into_iter()
            .find(|m| m.id.0 != machine.id.0 && m.hc_machine_id.as_ref() == Some(core))
    {
        if method != "machine.create" {
            internal(state.delete_machine(&machine.id))?;
            let catalog = state.accepted.clone();
            state.publish_config(catalog)?;
        }
        return Ok(json!(known));
    }
    if method == "machine.update" {
        internal(state.publish_machine(&machine))?;
    } else {
        internal(state.publish_machine_health(&machine))?;
    }
    let catalog = state.accepted.clone();
    state.publish_config(catalog)?;
    Ok(json!(machine))
}

async fn refresh(
    state: &Rc<RefCell<State>>,
    machine: &mut Machine,
    tools: &[troupe_contract::domain::Tool],
) -> std::result::Result<(), Fault> {
    if let MachineAddress::Desktop { client_id } = &machine.address {
        let (route, via) = {
            let state = state.borrow();
            let route = internal(state.store.desktop(client_id))?
                .and_then(|(_, route)| route)
                .ok_or((-32602, "No relay registered for this desktop"))?;
            (
                route,
                internal(super::relay::via(&state.data, &machine.id))?,
            )
        };
        internal(crate::machine::check_desktop(machine, &route, &via, tools).await)?;
    } else if matches!(machine.address, MachineAddress::Control {}) {
        let result = crate::machine::check_control(machine).await;
        crate::machine::record_health_failure(machine, result);
    } else {
        internal(crate::machine::check(machine, tools).await)?;
    }
    if let Some(core) = &machine.hc_machine_id {
        internal(super::sessions::before_machine_add(state, core).await)?;
    }
    Ok(())
}

async fn delete_desktop(
    state: &Rc<RefCell<State>>,
    m: &troupe_contract::domain::Machine,
    client: &str,
    confirmed: bool,
) -> std::result::Result<Value, Fault> {
    use troupe_contract::domain::MachineDeleteResult;
    let route = internal(state.borrow().store.desktop(client))?.and_then(|(_, route)| route);
    let reachable = match (&route, &m.hc_machine_id) {
        (Some(_), Some(core)) => super::sessions::plugin_reachable(core).await,
        _ => false,
    };
    let offline = || {
        let reason = format!(
            "The control plane cannot reach {}. Removal will leave Skill copies on this computer. Entries starting with troupe- and trust entries (including existing Claude grants) will be cleared when it reconnects as a Machine.",
            m.config.name
        );
        Fault {
            code: 1003,
            subject: None,
            message: reason.clone(),
            data: Some(json!({"target":{"resource":"machine","id":m.id},"reason":reason})),
        }
    };
    if !reachable && !confirmed && m.hc_machine_id.is_some() {
        return Err(offline());
    }
    let caches = super::sessions::repository_sync::CacheRemoval::check(
        state,
        &m.id.0,
        (!confirmed).then_some(m),
    )
    .await?;
    let left = || {
        MachineDeleteResult {
        warning: Some(
            "Control plane cannot reach this computer. Skill copies remain. Entries starting with troupe- and trust entries will be cleared when it reconnects as a Machine."
                .into(),
        ),
        paths: super::skills::offline_removal().paths,
    }
    };
    let removal = match &m.hc_machine_id {
        None => MachineDeleteResult {
            warning: None,
            paths: Vec::new(),
        },
        Some(core) if reachable => {
            match super::sessions::cleanup_plugin_machine(state, m, confirmed).await {
                Ok(true) => super::skills::remove(m).await?,
                Ok(false) => left(),
                Err(fault)
                    if fault.code == 1003 && !super::sessions::plugin_reachable(core).await =>
                {
                    return Err(offline());
                }
                Err(fault) => return Err(fault),
            }
        }
        Some(_) => left(),
    };
    caches.remove(state).await?;
    if let Some(route) = &route {
        internal(crate::machine::remove_named_route(route).await)?;
    }
    {
        let mut s = state.borrow_mut();
        internal(s.delete_machine(&m.id))?;
        s.desktop_probes.remove(&m.id.0);
        super::skills::forget(&mut s, &m.id.0)?;
        for (_, link) in s.relay_links.get(client).into_iter().flatten() {
            let _ = link.send(super::relay::Relay::Release(super::relay::REMOVED));
        }
        let catalog = s.accepted.clone();
        s.publish_config(catalog)?;
    }
    if !reachable {
        super::sessions::cleanup_plugin_machine(state, m, confirmed).await?;
    }
    Ok(serde_json::to_value(removal).map_err(anyhow::Error::from)?)
}

async fn register_desktop(
    state: &Rc<RefCell<State>>,
    client: &str,
    machine: &mut troupe_contract::domain::Machine,
) -> std::result::Result<bool, Fault> {
    loop {
        state.borrow_mut().registering_desktop = Some(client.to_owned());
        let result = refresh(state, machine, &[]).await;
        if state.borrow_mut().registering_desktop.take().is_some() {
            return result.map(|()| true);
        }
        *machine = internal(state.borrow().store.desktop(client))?
            .ok_or((-32602, "Unknown Machine"))?
            .0;
        if !state.borrow().relay_links.contains_key(client) {
            return Ok(false);
        }
    }
}

pub(super) async fn finish_registration(state: Rc<RefCell<State>>, client: String, id: String) {
    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    let current = internal(state.borrow().store.desktop(&client));
    let result = match current {
        Ok(Some((mut machine, _)))
            if machine.id.0 == id
                && state.borrow().relay_links.contains_key(&client)
                && matches!(
                    machine.setup,
                    troupe_contract::domain::MachineSetup::Probing
                ) =>
        {
            register_desktop(&state, &client, &mut machine)
                .await
                .map(|finished| finished.then_some(machine))
        }
        Ok(_) => Ok(None),
        Err(fault) => Err(fault),
    };
    let mut s = state.borrow_mut();
    s.desktop_probes.remove(&id);
    let saved = result.and_then(|machine| {
        let Some(machine) = machine else {
            return Ok(());
        };
        internal(s.publish_machine_health(&machine))?;
        let catalog = s.accepted.clone();
        s.publish_config(catalog)
    });
    if let Err(fault) = saved {
        eprintln!("desktop registration {id}: {fault:?}");
    }
}
