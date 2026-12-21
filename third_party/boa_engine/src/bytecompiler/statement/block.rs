use crate::bytecompiler::ByteCompiler;
use boa_ast::statement::Block;

impl ByteCompiler<'_> {
    /// Compile a [`Block`] `boa_ast` node
    pub(crate) fn compile_block(&mut self, block: &Block, use_expr: bool) {
        let scope = self.push_declarative_scope(block.scope());
        // HIWAVE PATCH (using-runtime): a block with `using` gets its own disposal stack,
        // including when every binding is local and no runtime environment is pushed.
        let dispose = Self::statement_list_has_sync_using(block.statement_list());
        if dispose {
            self.push_dispose_scope();
        }
        self.block_declaration_instantiation(block);
        self.compile_statement_list(block.statement_list(), use_expr, true);
        if dispose {
            self.pop_dispose_scope();
        }
        self.pop_declarative_scope(scope);
    }
}
