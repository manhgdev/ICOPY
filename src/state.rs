use crate::protocol::Offer;
use std::collections::VecDeque;
use uuid::Uuid;

#[derive(Clone, Copy, Debug)]
pub struct Ticket {
    generation: u64,
    clipboard_version: u64,
    id: Uuid,
}

#[derive(Default)]
pub struct ClipboardState {
    generation: u64,
    seen: VecDeque<Uuid>,
}

impl ClipboardState {
    pub fn begin(&mut self, id: Uuid, clipboard_version: u64) -> Option<Ticket> {
        if self.seen.contains(&id) {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        Some(Ticket {
            generation: self.generation,
            clipboard_version,
            id,
        })
    }

    pub fn commit(
        &mut self,
        ticket: Ticket,
        clipboard_version: u64,
        offer: &Offer,
        apply: impl FnOnce(&Offer) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        let allow_concurrent = matches!(
            offer.metadata().kind,
            crate::protocol::Kind::File | crate::protocol::Kind::Video
        );
        if (!allow_concurrent
            && (ticket.generation != self.generation
                || ticket.clipboard_version != clipboard_version))
            || ticket.id != offer.metadata().id
            || self.seen.contains(&ticket.id)
        {
            return Ok(false);
        }
        apply(offer)?;
        self.seen.push_back(ticket.id);
        if self.seen.len() > 1024 {
            self.seen.pop_front();
        }
        Ok(true)
    }
}
