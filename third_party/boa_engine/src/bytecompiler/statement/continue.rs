use crate::bytecompiler::{
    ByteCompiler,
    jump_control::{JumpRecord, JumpRecordAction, JumpRecordKind},
};
use boa_ast::statement::Continue;

impl ByteCompiler<'_> {
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn compile_continue(&mut self, node: Continue, _use_expr: bool) {
        let actions = self.continue_jump_record_actions(node);

        JumpRecord::new(JumpRecordKind::Continue, actions)
            .perform_actions(Self::DUMMY_ADDRESS, self);
    }

    fn continue_jump_record_actions(&self, node: Continue) -> Vec<JumpRecordAction> {
        let mut actions = Vec::default();
        for (i, info) in self.jump_info.iter().enumerate().rev() {
            // HIWAVE PATCH (using-runtime)
            let dispose = self.jump_info_open_dispose_count(i);
            actions.push(JumpRecordAction::DisposeScopes { count: dispose });
            let count = self.jump_info_open_environment_count(i);
            actions.push(JumpRecordAction::PopEnvironments { count });

            if !info.in_finally()
                && let Some((finally_throw_flag, finally_throw_index)) = info.finally_throw
            {
                actions.push(JumpRecordAction::HandleFinally {
                    index: info.jumps.len() as u32,
                    finally_throw_flag,
                    finally_throw_index,
                });
                actions.push(JumpRecordAction::Transfer { index: i as u32 });
            }

            if let Some(label) = node.label() {
                if self.loop_has_label(i, label) {
                    actions.push(JumpRecordAction::Transfer { index: i as u32 });
                    break;
                }
            } else if info.is_loop() {
                actions.push(JumpRecordAction::Transfer { index: i as u32 });
                break;
            }

            if info.iterator_loop() {
                actions.push(JumpRecordAction::CloseIterator {
                    r#async: info.for_await_of_loop(),
                });
            }
        }

        actions.reverse();
        actions
    }

    /// Whether the jump-info entry `index` is a loop that `label` names.
    ///
    /// A loop in a stacked label set (`a: b: for (;;) {}`) is compiled with its innermost label only; the
    /// labels in front of it are entries of their own, directly below it on the stack. `continue a` has to
    /// reach the loop, not the entry of `a`: a jump to that entry restarts the labelled statement, running
    /// the loop's initialiser again, so the loop never ended.
    fn loop_has_label(&self, index: usize, label: boa_interner::Sym) -> bool {
        let info = &self.jump_info[index];
        if !info.is_loop() {
            return false;
        }
        if info.label() == Some(label) {
            return true;
        }
        self.jump_info[..index]
            .iter()
            .rev()
            .take_while(|outer| outer.is_labelled())
            .any(|outer| outer.label() == Some(label))
    }
}
