//! Per-open uPhone request results and events, shared by duplicate handles.
use super::{contracts::Lease, Arc, Mutex, Vfs};
use serde::{Deserialize, Serialize};

const REQUEST_COMPLETE: u32 = 0x2000_0000;
const COMPLETIONS_ONLY: u32 = 0x20;
// PDM SMS category 2, subtype 4. The native PMSEvent worker reads a
// separate submission reference after it gets this notification.
const SMS_SUBMITTED_NOTICE: u32 = 0x0804;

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
    Power,
    OwnNumber,
    SmsSubmitted,
}

impl PalQuery {
    fn has_payload(self) -> bool {
        matches!(self, Self::At | Self::OwnNumber)
    }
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
    #[serde(alias = "at_reply")]
    payload: Option<Vec<u8>>,
    // Serialized separately by the VFS device record to preserve the layout
    // of PAL state in older snapshots.
    #[serde(skip)]
    pub(super) sms_submission: Option<SmsSubmission>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum SmsSubmission {
    Unread,
    ReferenceReady,
}

impl From<LegacyPalState> for PalState {
    fn from(stream: LegacyPalState) -> Self {
        Self {
            stream,
            payload: None,
            sms_submission: None,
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

    pub(super) fn has_pending(&self, query: PalQuery) -> bool {
        self.stream
            .completion
            .as_ref()
            .is_some_and(|completion| completion.query == query)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let stream = &self.stream;
        let pending_payload = stream
            .completion
            .as_ref()
            .is_some_and(|result| result.query.has_payload());
        if pending_payload != self.payload.is_some()
            || self.payload.as_ref().is_some_and(|reply| {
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
        if query.has_payload() {
            return Err(87);
        }
        self.complete_query(query, result, None)
    }

    pub fn complete_payload(&self, query: PalQuery, reply: Vec<u8>) -> Result<(u32, String), u32> {
        if !query.has_payload() || reply.len() > 256 || reply.last() != Some(&0) {
            return Err(87);
        }
        self.complete_query(query, 0, Some(reply))
    }

    fn complete_query(
        &self,
        query: PalQuery,
        result: u32,
        payload: Option<Vec<u8>>,
    ) -> Result<(u32, String), u32> {
        let mut state = self.state.lock().unwrap();
        let event = state
            .stream
            .subscription
            .as_ref()
            .filter(|notification| {
                query != PalQuery::SmsSubmitted || notification.mask & COMPLETIONS_ONLY == 0
            })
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
        state.payload = payload;
        Ok((cookie, event))
    }

    pub fn take_result(&self, query: PalQuery) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        if query == PalQuery::SmsSubmitted
            && state.sms_submission == Some(SmsSubmission::ReferenceReady)
        {
            state.sms_submission = None;
            // Host SMS transports do not expose the GSM submission reference.
            return Some(0);
        }
        if !query.has_payload()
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

    pub fn take_payload(&self, query: PalQuery, capacity: usize) -> Result<Vec<u8>, u32> {
        let mut state = self.state.lock().unwrap();
        let reply = state
            .payload
            .as_ref()
            .filter(|_| {
                state
                    .stream
                    .completion
                    .as_ref()
                    .is_some_and(|result| result.query == query && !result.unread)
            })
            .ok_or(259u32)?;
        if reply.len() > capacity {
            return Err(122);
        }
        state.stream.completion = None;
        Ok(state.payload.take().unwrap())
    }

    pub fn next_event(&self) -> Option<[u32; 2]> {
        let mut state = self.state.lock().unwrap();
        if let Some(result) = state
            .stream
            .completion
            .as_mut()
            .filter(|result| result.unread)
        {
            let cookie = result.cookie;
            let result_is_sms = result.query == PalQuery::SmsSubmitted;
            // Powering down has no final response query. The DAL only
            // sends FINISH_POWER after bringing the radio back up.
            if result.query == PalQuery::Power && result.result != 0 {
                state.stream.completion = None;
            } else {
                result.unread = false;
            }
            return Some(if result_is_sms {
                [SMS_SUBMITTED_NOTICE, 0]
            } else {
                [REQUEST_COMPLETE, cookie]
            });
        }
        if state.sms_submission == Some(SmsSubmission::Unread) {
            state.sms_submission = Some(SmsSubmission::ReferenceReady);
            return Some([SMS_SUBMITTED_NOTICE, 0]);
        }
        state.stream.sim_notice.take().map(|code| [code, 0])
    }

    pub fn clear_events(&self) -> bool {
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
            state.payload = None;
        }
        // A synchronous radio query can clear the event while the independent
        // SMS indication is queued for the PMS worker.
        state.sms_submission == Some(SmsSubmission::Unread)
    }

    fn notify_sms_submission(&self) -> Option<String> {
        let mut state = self.state.lock().unwrap();
        let event = state
            .stream
            .subscription
            .as_ref()
            .filter(|notification| notification.mask & COMPLETIONS_ONLY == 0)?
            .event
            .clone();
        state.sms_submission = Some(SmsSubmission::Unread);
        Some(event)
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
    pub fn reset_pal_sim_notices(&self) {
        for open in self.pal_handles.values() {
            let mut state = open.state.lock().unwrap();
            state.stream.last_sim_notice = None;
            state.stream.sim_notice = None;
        }
    }

    pub fn pal_sms_submitted_events(&self) -> impl Iterator<Item = String> + '_ {
        self.pal_handles
            .values()
            .filter_map(|open| open.notify_sms_submission())
    }

    pub fn pal_sim_notifications(&self, code: u32) -> impl Iterator<Item = String> + '_ {
        self.pal_handles
            .values()
            .filter_map(move |open| open.observe_sim(code))
    }
}
