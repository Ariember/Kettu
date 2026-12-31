use super::*;

impl Local {
    pub(in super::super) fn start_report(
        &mut self,
        profile: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
        session: &str,
        message: &str,
        claim: impl FnOnce() -> ResultOf<()>,
    ) -> ResultOf<()> {
        let writer = Writer::open(profile, session)?;
        if !tools::can_dispatch(&writer.agent, writer.mode.as_deref()) {
            return Err("operation_restricted");
        }
        let turn = self.plan_turn(
            profile,
            &writer.agent,
            writer.cwd.clone(),
            writer.resume.clone(),
            writer.model.clone(),
            writer.mode.clone(),
            writer.effort.clone(),
            &message.into(),
            None,
        )?;
        let (id, epoch) = resume
            .rows
            .iter()
            .find_map(|(key, row)| {
                let id = key.parse::<usize>().ok()?;
                if resume.bound(id) != Some(session) {
                    return None;
                }
                Some((id, u32::try_from(row["epoch"].as_u64()?).ok()?))
            })
            .unwrap_or((0, 1));
        let base = self.lengths.get(&id).copied().unwrap_or(0);
        // Claim immediately before starting the agent, after all preflight
        // checks. Never replay an unattended turn after a process failure.
        claim()?;
        self.turns
            .start(
                writer,
                turn,
                id,
                epoch,
                session,
                base,
                self.older.contains_key(&id),
                None,
                resume,
                responses,
            )
            .map_err(committed)?;
        self.search.invalidate();
        Ok(())
    }
}
