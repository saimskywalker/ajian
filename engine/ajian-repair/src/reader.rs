//! Buffered reads with a bound on the work done.

use ajian_io::{Error, ReadAt};

/// How much is read from the source at a time.
const BUF: usize = 1 << 20;

/// Reads a source through one buffer and counts the bytes handled, so that a
/// file made to be slow ends the search instead of the user's patience.
pub(crate) struct Reader<'a> {
    source: &'a dyn ReadAt,
    size: u64,
    buf: Vec<u8>,
    at: u64,
    /// The first read that failed. The data looks as if it ended there.
    pub(crate) error: Option<Error>,
    /// How many bytes may still be handled.
    budget: u64,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(source: &'a dyn ReadAt, budget: u64) -> Self {
        Self {
            source,
            size: source.size(),
            buf: Vec::new(),
            at: 0,
            error: None,
            budget,
        }
    }

    /// A reader that may handle each byte of `source` a bounded number of
    /// times.
    pub(crate) fn bounded(source: &'a dyn ReadAt) -> Self {
        Self::for_bytes(source, source.size())
    }

    /// The same for a part of `source` that has `len` bytes.
    pub(crate) fn for_bytes(source: &'a dyn ReadAt, len: u64) -> Self {
        Self::new(source, len.saturating_mul(32).saturating_add(4 << 20))
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Books `n` bytes of work.
    pub(crate) fn spend(&mut self, n: u64) {
        self.budget = self.budget.saturating_sub(n);
    }

    /// How much work is left.
    pub(crate) fn left(&self) -> u64 {
        self.budget
    }

    /// Whether the work allowed is used up. All reads are empty from then on.
    pub(crate) fn spent(&self) -> bool {
        self.budget == 0
    }

    /// The bytes at `pos`: `n` of them, or fewer at the end of the data.
    /// `n` may be at most 1 MiB.
    pub(crate) fn peek(&mut self, pos: u64, n: usize) -> &[u8] {
        let n = n.min(BUF);
        let end = pos.saturating_add(to_u64(n)).min(self.size);
        if pos >= end || self.budget == 0 {
            return &[];
        }
        if pos < self.at || end > self.at.saturating_add(to_u64(self.buf.len())) {
            self.fill(pos);
        }
        let from = usize::try_from(pos.saturating_sub(self.at)).unwrap_or(usize::MAX);
        let rest = self.buf.get(from..).unwrap_or(&[]);
        rest.get(..n).unwrap_or(rest)
    }

    /// What the buffer has at `pos`, at least one byte when there is one.
    pub(crate) fn window(&mut self, pos: u64) -> &[u8] {
        if self.peek(pos, 1).is_empty() {
            return &[];
        }
        let from = usize::try_from(pos.saturating_sub(self.at)).unwrap_or(usize::MAX);
        self.buf.get(from..).unwrap_or(&[])
    }

    fn fill(&mut self, pos: u64) {
        let want = usize::try_from(self.size.saturating_sub(pos)).map_or(BUF, |n| n.min(BUF));
        self.spend(to_u64(want));
        self.buf.resize(want, 0);
        self.at = pos;
        if let Err(error) = self.source.read_exact_at(pos, &mut self.buf) {
            self.buf.clear();
            self.error.get_or_insert(error);
        }
    }
}

/// Widens a length to `u64`. Lossless on every platform Ajian supports.
pub(crate) fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}
