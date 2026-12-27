//! Word's fields as a Mealy transducer, one for both formats: `begin`, `separate` and `end` feed it,
//! `standing` outputs whether an instruction hides what stands here, `finish` ends it.

/// The fields open around a character, the outermost first, each as how many instructions
/// (ECMA-376 §17.16.18, [MS-DOC] §2.8.25) are open up to and including it: four bytes, as a `.doc`
/// has no inflation bound and a field may open per character.
#[derive(Default)]
pub(crate) struct Fields(Vec<u32>);

/// Whether what stands here is the document's text: an instruction's own fields hold none.
pub(crate) enum Standing {
    Shown,
    Instructing,
}

/// A field separated or ended that never began.
pub(crate) struct Unbegun;

/// A field begun within `u32::MAX` open instructions.
pub(crate) struct Crowded;

/// The text ended within an instruction, so what followed its field's beginning was dropped.
pub(crate) struct Unended;

impl Fields {
    pub(crate) fn begin(&mut self) -> Result<(), Crowded> {
        let beneath = self.0.last().copied().unwrap_or_default();
        self.0.push(beneath.checked_add(1).ok_or(Crowded)?);
        Ok(())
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
        match self.0.last() {
            None | Some(0) => Standing::Shown,
            Some(1..) => Standing::Instructing,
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
