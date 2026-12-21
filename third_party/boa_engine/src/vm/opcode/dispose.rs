//! `using` declaration disposal opcodes.
//!
//! HIWAVE PATCH (using-runtime)

use crate::{
    Context, JsResult,
    builtins::disposable_stack::{Hint, add_value, dispose_sync},
    vm::opcode::{Operation, RegisterOperand},
};

/// `PushDisposeScope` implements the Opcode Operation for `Opcode::PushDisposeScope`.
///
/// Operation:
///  - Open a disposal stack for the `using` declarations of this block, function or loop head.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PushDisposeScope;

impl PushDisposeScope {
    #[inline(always)]
    pub(super) fn operation((): (), context: &mut Context) {
        context
            .vm
            .frame_mut()
            .dispose_scopes
            .push(crate::vm::DisposeScope::default());
    }
}

impl Operation for PushDisposeScope {
    const NAME: &'static str = "PushDisposeScope";
    const INSTRUCTION: &'static str = "INST - PushDisposeScope";
    const COST: u8 = 1;
}

/// `AddDisposableResource` implements the Opcode Operation for `Opcode::AddDisposableResource`.
///
/// Operation:
///  - `AddDisposableResource` of the value in `src` onto the current disposal stack, sync hint.
///
/// Registers:
///  - Input: src
#[derive(Debug, Clone, Copy)]
pub(crate) struct AddDisposableResource;

impl AddDisposableResource {
    #[inline(always)]
    pub(super) fn operation(src: RegisterOperand, context: &mut Context) -> JsResult<()> {
        let value = context.vm.get_register(src.into()).clone();
        let mut added = Vec::new();
        add_value(&mut added, &value, Hint::Sync, context)?;
        context
            .vm
            .frame_mut()
            .dispose_scopes
            .last_mut()
            .expect("using declaration without a disposal stack")
            .resources
            .append(&mut added);
        Ok(())
    }
}

impl Operation for AddDisposableResource {
    const NAME: &'static str = "AddDisposableResource";
    const INSTRUCTION: &'static str = "INST - AddDisposableResource";
    const COST: u8 = 4;
}

/// `DisposeScope` implements the Opcode Operation for `Opcode::DisposeScope`.
///
/// Operation:
///  - `DisposeResources` of the current disposal stack, last resource first, then drop the stack.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DisposeScope;

impl DisposeScope {
    #[inline(always)]
    pub(super) fn operation((): (), context: &mut Context) -> JsResult<()> {
        // A disposer call pushes a frame and clears `return_value`. A `return`
        // that reaches this opcode through a jump record still needs that value.
        let saved_return = context.vm.get_return_value();
        let mut scope = context
            .vm
            .frame_mut()
            .dispose_scopes
            .pop()
            .expect("DisposeScope without a disposal stack");
        let result = dispose_sync(std::mem::take(&mut scope.resources), context);
        context.vm.set_return_value(saved_return);
        result?;
        Ok(())
    }
}

impl Operation for DisposeScope {
    const NAME: &'static str = "DisposeScope";
    const INSTRUCTION: &'static str = "INST - DisposeScope";
    const COST: u8 = 4;
}
