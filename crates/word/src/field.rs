//! Word's fields as a stack machine, one for both formats: an instruction dropped, a result kept.

/// A field's phase (ECMA-376 §17.16.18, [MS-DOC] §2.8.25).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Instruction,
    Result,
}

/// The fields open around a character, the outermost first.
#[derive(Default)]
pub(crate) struct Fields(Vec<Phase>);

/// Whether what stands here is the document's text: an instruction's own fields hold none.
pub(crate) enum Standing {
    Shown,
    Instructing,
}

/// A field separated or ended that never began.
pub(crate) struct Unbegun;

/// The text ended within an instruction, so what followed its field's beginning was dropped.
pub(crate) struct Unended;

impl Fields {
    pub(crate) fn begin(&mut self) {
        self.0.push(Phase::Instruction);
    }

    pub(crate) fn separate(&mut self) -> Result<(), Unbegun> {
        *self.0.last_mut().ok_or(Unbegun)? = Phase::Result;
        Ok(())
    }

    pub(crate) fn end(&mut self) -> Result<(), Unbegun> {
        self.0.pop().map(drop).ok_or(Unbegun)
    }

    pub(crate) fn standing(&self) -> Standing {
        match self.0.iter().find(|&&phase| phase == Phase::Instruction) {
            Some(_) => Standing::Instructing,
            None => Standing::Shown,
        }
    }

    /// The text's end: a result left open was shown whole, an instruction left open hid text.
    pub(crate) fn finish(self) -> Result<(), Unended> {
        match self.standing() {
            Standing::Shown => Ok(()),
            Standing::Instructing => Err(Unended),
        }
    }
}
