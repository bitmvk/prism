use super::*;

impl Engine {
    pub fn tool_ctx(
        &self,
        caller: crate::tool::Caller,
        rec: &EditRecord,
        inst: InstanceId,
    ) -> Result<Ctx> {
        let res = self.resolve(rec);
        let layout = self.source_layout(caller, &res)?;
        if let Some(i) = rec.find(inst) {
            return Ok(layout.ctx_of(res.def(i)?, inst, ReadScale::SOURCE));
        }
        if rec.find_mask_stack(inst).is_some() {
            return Ok(layout.mask_stack_ctx(inst, ReadScale::SOURCE));
        }
        Err(EngineError::UnknownInstance(inst))
    }

    #[cfg(feature = "test-util")]
    pub fn set_param(
        &self,
        caller: crate::tool::Caller,
        rec: &mut EditRecord,
        id: InstanceId,
        path: &crate::params::ParamPath,
        value: crate::params::ParamValue,
    ) -> Result<()> {
        let inst = rec.find(id).ok_or(EngineError::UnknownInstance(id))?;
        let def = (self.registry.tool_arc(inst.tool()))
            .ok_or_else(|| EngineError::UnknownTool(inst.tool().clone()))?;
        let ctx = match def.callbacks.defines(crate::tool::Hook::OnChange) {
            true => Some(self.tool_ctx(caller, rec, id)?),
            false => None,
        };
        rec.edit_instance(&self.registry, id, |inst| {
            inst.apply_param_with(&def, caller, path, value, || {
                ctx.expect("set_param builds the context whenever the tool has on_change")
            })
        })
        .expect("found above")?;
        Ok(())
    }
}
