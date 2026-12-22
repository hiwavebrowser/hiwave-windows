use crate::{LinearPosition, LinearSpan, Position};

/// Source text.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug)]
pub struct SourceText {
    source_text: Vec<u16>,
    /// HIWAVE PATCH (lazy-reparse): linear position of the first stored code unit.
    base: usize,
    /// HIWAVE PATCH (lazy-reparse): the line and column where each function that can be parsed again from its text
    /// starts, by linear position. A table of its own, not a field of every `LinearSpan`: that would make every
    /// node that has a span (and `Statement`, which is held 199k times in a large script) bigger.
    #[cfg_attr(feature = "serde", serde(skip))]
    function_starts: rustc_hash::FxHashMap<usize, Position>,
}

impl SourceText {
    /// Constructs a new, empty `SourceText` with at least the specified capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            source_text: Vec::with_capacity(capacity),
            base: 0,
            function_starts: rustc_hash::FxHashMap::default(),
        }
    }

    /// HIWAVE PATCH (lazy-reparse): notes that a function starts at `linear`, at `position`.
    pub fn record_function_start(&mut self, linear: LinearPosition, position: Position) {
        self.function_starts.insert(linear.pos(), position);
    }

    /// HIWAVE PATCH (lazy-reparse): the line and column of a function that starts at `linear`, if it was noted.
    #[must_use]
    pub fn function_start(&self, linear: LinearPosition) -> Option<Position> {
        self.function_starts.get(&linear.pos()).copied()
    }

    /// HIWAVE PATCH (lazy-reparse): set the linear position the first stored code unit stands for.
    pub fn set_base(&mut self, base: usize) {
        self.base = base;
    }

    /// Get current `LinearPosition`.
    #[must_use]
    pub fn cur_linear_position(&self) -> LinearPosition {
        LinearPosition::new(self.base.wrapping_add(self.source_text.len()))
    }

    /// Get code points from `pos` to the current end.
    #[must_use]
    pub fn get_code_points_from_pos(&self, pos: LinearPosition) -> &[u16] {
        &self.source_text[pos.pos().saturating_sub(self.base)..]
    }

    /// Get code points within `span`.
    #[must_use]
    pub fn get_code_points_from_span(&self, span: LinearSpan) -> &[u16] {
        &self.source_text[span.start().pos().saturating_sub(self.base)..span.end().pos().saturating_sub(self.base)]
    }

    /// Remove last code point.
    #[inline]
    pub fn remove_last_code_point(&mut self) {
        self.source_text.pop();
    }

    /// Collect code point.
    ///
    /// # Panics
    ///
    /// On invalid code point.
    #[inline]
    pub fn collect_code_point(&mut self, cp: u32) {
        if let Ok(cu) = cp.try_into() {
            self.push(cu);
            return;
        }
        let cp = cp - 0x10000;
        let cu1 = (cp / 0x400 + 0xD800)
            .try_into()
            .expect("Invalid code point");
        let cu2 = (cp % 0x400 + 0xDC00)
            .try_into()
            .expect("Invalid code point");
        self.push(cu1);
        self.push(cu2);
    }

    #[inline]
    fn push(&mut self, cp: u16) {
        self.source_text.push(cp);
    }
}

const DEFAULT_CAPACITY: usize = 4 * 1024;

impl Default for SourceText {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }
}
