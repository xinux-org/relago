use relago_journal::Entry;

use crate::fields::Fields;
use crate::ids::MessageId;
use crate::{Ctx, Descriptor, Detector, DetectorInput, DetectorOutput, Event, Skip};

pub trait Collector: Send {
    // Built once, when the detector is wrapped.
    fn descriptor(&self) -> Descriptor;
    // The `MESSAGE_ID`s this collector handles; other entries never reach
    // `collect`, even if the daemon delivers them (RFC 0001 §5.2).
    fn message_ids(&self) -> &[MessageId];
    fn collect(&self, entry: &Entry, ctx: &Ctx) -> Result<Event, Skip>;
}

pub struct Collect<C> {
    collector: C,
    descriptor: Descriptor,
}

impl<C: Collector> Collect<C> {
    pub fn new(collector: C) -> Self {
        let descriptor = collector.descriptor();
        Self {
            collector,
            descriptor,
        }
    }

    // event for one entry, or why there is none.
    pub fn event(&self, entry: &Entry, ctx: &Ctx) -> Result<crate::RawEvent, Skip> {
        let ours = entry
            .optional::<MessageId>("MESSAGE_ID")
            .ok()
            .flatten()
            .is_some_and(|id| self.collector.message_ids().contains(&id));
        if !ours {
            return Err(Skip::NotMine);
        }
        self.collector
            .collect(entry, ctx)?
            .build(self.descriptor.id.clone())
    }

}

impl<C: Collector> Detector for Collect<C> {
    fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    fn on_input(&mut self, input: DetectorInput<'_>, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        let DetectorInput::Entry(entry) = input else {
            return Vec::new();
        };
        self.event(entry, ctx).map_or_else(
            |_| Vec::new(),
            |event| vec![DetectorOutput::Emit(Box::new(event))],
        )
    }
}
