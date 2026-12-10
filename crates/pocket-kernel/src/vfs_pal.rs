//! Per-open uPhone request results and events, shared by duplicate handles.
use super::{contracts::Lease, Arc, Mutex, Vfs};
use serde::{Deserialize, Serialize};

const REQUEST_COMPLETE: u32 = 0x2000_0000;
const COMPLETIONS_ONLY: u32 = 0x20;

pub struct PalOpen {
    pub(super) _lease: Arc<Lease>,
    state: Mutex<PalState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PalNotification {
    event: String,
    mask: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PalQuery {
    Registration,
    SimLock,
    Signal,
    PinLock,
    At,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PalCompletion {
    query: PalQuery,
    result: u32,
    cookie: u32,
    unread: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LegacyPalState {
    subscription: Option<PalNotification>,
    completion: Option<PalCompletion>,
    cookie: u32,
    last_sim_notice: Option<u32>,
    sim_notice: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PalState {
    stream: LegacyPalState,
    at_reply: Option<Vec<u8>>,
}

impl From<LegacyPalState> for PalState {
    fn from(stream: LegacyPalState) -> Self {
        Self {
            stream,
            at_reply: None,
        }
    }
}

impl PalState {
    pub(super) fn legacy(subscription: Option<PalNotification>) -> Self {
        LegacyPalState {
            subscription,
            ..LegacyPalState::default()
        }
        .into()
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let stream = &self.stream;
        let pending_at = stream
            .completion
            .as_ref()
            .is_some_and(|result| result.query == PalQuery::At);
        if pending_at != self.at_reply.is_some()
            || self.at_reply.as_ref().is_some_and(|reply| {
                reply.is_empty() || reply.len() > 256 || reply.last() != Some(&0)
            })
            || stream.subscription.as_ref().is_some_and(|subscription| {
                subscription.event.is_empty()
                    || subscription.event.encode_utf16().count() > 31
                    || subscription.event.contains('\0')
            })
            || stream
                .completion
                .as_ref()
                .is_some_and(|result| result.cookie == 0 || result.cookie != stream.cookie)
            || [stream.last_sim_notice, stream.sim_notice]
                .into_iter()
                .flatten()
                .any(|code| !(0x2001..=0x2004).contains(&code))
        {
            return Err("invalid PAL1 stream state".into());
        }
        Ok(())
    }
}

impl PalOpen {
    pub(super) fn new(lease: Arc<Lease>, state: PalState) -> Self {
        Self {
            _lease: lease,
            state: Mutex::new(state),
        }
    }

    pub(super) fn snapshot(&self) -> Result<PalState, String> {
        self.state
            .lock()
            .map(|state| state.clone())
            .map_err(|_| "PAL1 stream state poisoned".into())
    }

    pub fn access(&self) -> u32 {
        self._lease.access
    }

    pub fn subscribe(&self, event: String, mask: u32) {
        let mut state = self.state.lock().unwrap();
        let mask = state
            .stream
            .subscription
            .as_ref()
            .map_or(mask, |old| old.mask | mask);
        state.stream.subscription = Some(PalNotification { event, mask });
    }

    pub fn notification_event(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .stream
            .subscription
            .as_ref()
            .map(|notification| notification.event.clone())
    }

    /// The firmware serializes status queries on a PAL open description.
    pub fn complete(&self, query: PalQuery, result: u32) -> Result<(u32, String), u32> {
        if query == PalQuery::At {
            return Err(87);
        }
        self.complete_query(query, result, None)
    }

    pub fn complete_at(&self, reply: Vec<u8>) -> Result<(u32, String), u32> {
        if reply.len() > 256 || reply.last() != Some(&0) {
            return Err(87);
        }
        self.complete_query(PalQuery::At, 0, Some(reply))
    }

    fn complete_query(
        &self,
        query: PalQuery,
        result: u32,
        at_reply: Option<Vec<u8>>,
    ) -> Result<(u32, String), u32> {
        let mut state = self.state.lock().unwrap();
        let event = state
            .stream
            .subscription
            .as_ref()
            .map(|notification| notification.event.clone())
            .ok_or(6u32)?;
        if state.stream.completion.is_some() {
            return Err(170);
        }
        let cookie = state.stream.cookie.wrapping_add(1).max(1);
        state.stream.cookie = cookie;
        state.stream.completion = Some(PalCompletion {
            query,
            result,
            cookie,
            unread: true,
        });
        state.at_reply = at_reply;
        Ok((cookie, event))
    }

    pub fn take_result(&self, query: PalQuery) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        if query != PalQuery::At
            && state
                .stream
                .completion
                .as_ref()
                .is_some_and(|result| result.query == query && !result.unread)
        {
            return state.stream.completion.take().map(|result| result.result);
        }
        None
    }

    pub fn take_at(&self, capacity: usize) -> Result<Vec<u8>, u32> {
        let mut state = self.state.lock().unwrap();
        let reply = state
            .at_reply
            .as_ref()
            .filter(|_| {
                state
                    .stream
                    .completion
                    .as_ref()
                    .is_some_and(|result| result.query == PalQuery::At && !result.unread)
            })
            .ok_or(259u32)?;
        if reply.len() > capacity {
            return Err(122);
        }
        state.stream.completion = None;
        Ok(state.at_reply.take().unwrap())
    }

    pub fn next_event(&self) -> Option<[u32; 2]> {
        let mut state = self.state.lock().unwrap();
        if let Some(result) = state
            .stream
            .completion
            .as_mut()
            .filter(|result| result.unread)
        {
            result.unread = false;
            return Some([REQUEST_COMPLETE, result.cookie]);
        }
        state.stream.sim_notice.take().map(|code| [code, 0])
    }

    pub fn clear_events(&self) {
        let mut state = self.state.lock().unwrap();
        state.stream.sim_notice = None;
        // The native client clears events after receiving completion, then reads the result.
        if state
            .stream
            .completion
            .as_ref()
            .is_some_and(|result| result.unread)
        {
            state.stream.completion = None;
            state.at_reply = None;
        }
    }

    fn observe_sim(&self, code: u32) -> Option<String> {
        let mut state = self.state.lock().unwrap();
        let event = state
            .stream
            .subscription
            .as_ref()
            .filter(|notification| notification.mask & COMPLETIONS_ONLY == 0)?
            .event
            .clone();
        if state.stream.last_sim_notice == Some(code) {
            return None;
        }
        state.stream.last_sim_notice = Some(code);
        state.stream.sim_notice = Some(code);
        Some(event)
    }
}

impl Vfs {
    pub fn pal_sim_notifications(&self, code: u32) -> impl Iterator<Item = String> + '_ {
        self.pal_handles
            .values()
            .filter_map(move |open| open.observe_sim(code))
    }
}
