//! Word's fields as a Mealy transducer, one for both formats: `begin`, `separate` and `end` feed it,
//! `standing` outputs whether an instruction hides what stands here, `finish` ends it.

/// The fields open around a character, the outermost first, each as what stands in it (ECMA-376
/// §17.16.18, [MS-DOC] §2.8.25): a byte, as a `.doc` has no inflation bound and a field may open per
/// character.
#[derive(Default)]
pub(crate) struct Fields(Vec<Standing>);

/// Whether what stands here is the document's text: an instruction's own fields hold none.
#[derive(Clone, Copy, Default)]
pub(crate) enum Standing {
    #[default]
    Shown,
    Instructing,
}

/// A field separated or ended that never began.
pub(crate) struct Unbegun;

/// The text ended within an instruction, so what followed its field's beginning was dropped.
pub(crate) struct Unended;

impl Fields {
    pub(crate) fn begin(&mut self) {
        self.0.push(Standing::Instructing);
    }

    pub(crate) fn separate(&mut self) -> Result<(), Unbegun> {
        let (top, beneath) = self.0.split_last_mut().ok_or(Unbegun)?;
        *top = beneath.last().copied().unwrap_or_default();
        Ok(())
    }

    pub(crate) fn end(&mut self) -> Result<(), Unbegun> {
        self.0.pop().ok_or(Unbegun)?;
        Ok(())
    }

    pub(crate) fn standing(&self) -> Standing {
        self.0.last().copied().unwrap_or_default()
    }

    /// The text's end: a result left open was shown whole, an instruction left open hid text.
    pub(crate) fn finish(self) -> Result<(), Unended> {
        match self.standing() {
            Standing::Shown => Ok(()),
            Standing::Instructing => Err(Unended),
        }
    }
}
