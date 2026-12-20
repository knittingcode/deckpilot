//! Size limits of ABI 1. Both sides enforce them; the receiving side never
//! trusts the sender to have done so.

/// Largest frame the supervisor sends to the host (design §3.6: 2 MiB).
pub const MAX_FRAME_TO_HOST: usize = 2 << 20;
/// Largest frame the host sends to the supervisor (design §3.6: 256 KiB).
pub const MAX_FRAME_TO_SUPERVISOR: usize = 256 << 10;
/// Largest `load` frame (the module bytes, base64 in JSON). Only the first
/// frame after `ready` may be this large.
pub const MAX_LOAD_FRAME: usize = 24 << 20;
/// Largest wasm module the host accepts.
pub const MAX_MODULE_BYTES: usize = 16 << 20;
/// Committed memory of the whole host process, where the OS enforces it
/// (Windows Job Object, set by the supervisor and checked by the host).
/// Linear memory is capped separately per Store.
pub const HOST_PROCESS_MEMORY: usize = 256 << 20;

/// Largest invocation input (JSON) the host writes into guest memory.
pub const MAX_GUEST_INPUT: usize = 1 << 20;
/// Largest invocation output (JSON) the host reads from guest memory. Leaves
/// room for the frame envelope inside [`MAX_FRAME_TO_SUPERVISOR`].
pub const MAX_GUEST_OUTPUT: usize = 192 << 10;
/// Largest `host_call` request a guest may pass.
pub const MAX_HOST_CALL_REQUEST: usize = 64 << 10;
/// Largest `host_call` reply written back into guest memory.
pub const MAX_HOST_CALL_REPLY: usize = 1 << 20;
/// `host_call`s one invocation may make. More is a guest fault (trap).
pub const MAX_HOST_CALLS_PER_INVOCATION: u32 = 256;
/// The most `host_call`s one invocation may be given through
/// [`GuestLimits::host_calls`](crate::protocol::GuestLimits::host_calls):
/// the Scripts plugin's per-run budget (`runtime.hostCalls`, plugin API
/// 1.14). Every other plugin keeps [`MAX_HOST_CALLS_PER_INVOCATION`].
pub const MAX_SCRIPT_HOST_CALLS: u32 = 4096;
/// The most `script.poll` calls one invocation may be given through
/// [`GuestLimits::polls`](crate::protocol::GuestLimits::polls), counted
/// apart from the other calls (decision D2).
pub const MAX_SCRIPT_POLLS: u32 = 8192;

/// Action names and parameter keys.
pub const MAX_NAME_LEN: usize = 64;
/// Strings inside parameters and result data.
pub const MAX_STRING_LEN: usize = 16 << 10;
/// Elements of one list value.
pub const MAX_LIST_LEN: usize = 256;
/// Entries of a parameter or data map.
pub const MAX_MAP_ENTRIES: usize = 64;
/// Nesting of list values.
pub const MAX_VALUE_DEPTH: usize = 4;
/// Result messages.
pub const MAX_MESSAGE_LEN: usize = 1024;
/// Error codes (`[a-z][a-z0-9-]*`).
pub const MAX_CODE_LEN: usize = 64;

/// URL in `http.fetch`.
pub const MAX_URL_LEN: usize = 8 << 10;
/// URL in `url.open` (like the built-in `system.open-url`).
pub const MAX_OPEN_URL_LEN: usize = 2 << 10;
/// Headers in one `http.fetch`.
pub const MAX_HEADERS: usize = 32;
/// One header name or value.
pub const MAX_HEADER_LEN: usize = 4 << 10;
/// Request body in one `http.fetch`.
pub const MAX_BODY_LEN: usize = 32 << 10;
/// Credential slot key in `http.fetch` `auth`.
pub const MAX_CREDENTIAL_KEY: usize = 32;
/// Largest plugin descriptor (`dp_describe` output, JSON).
pub const MAX_DESCRIPTOR: usize = 64 << 10;
/// One log line (design §5.2).
pub const MAX_LOG_LEN: usize = 2 << 10;
/// Characters of a `fatal` message's `detail`: the host sends at most this
/// many, and the supervisor cuts and cleans whatever arrives to at most this
/// many before anyone logs or shows it (#688).
pub const MAX_FATAL_DETAIL: usize = 512;
/// Notification title and body (design §5.2).
pub const MAX_NOTIFY_TITLE: usize = 64;
/// Notification body (design §5.2).
pub const MAX_NOTIFY_BODY: usize = 300;
/// Why a notification was not shown, in a `notify` reply (longer reasons
/// are cut).
pub const MAX_NOTIFY_REASON: usize = 200;
/// Storage key (design §5.2).
pub const MAX_STORAGE_KEY: usize = 128;
/// Storage value, serialized (design §5.2).
pub const MAX_STORAGE_VALUE: usize = 64 << 10;
/// Relative id of one of the plugin's own variables (the manifest's limit).
pub const MAX_VARIABLE_ID: usize = 100;
/// Published variable value, serialized (design §5.2: 16 KiB).
pub const MAX_VARIABLE_VALUE: usize = 16 << 10;
/// Workflow name in a `run.context` reply (longer names are cut).
pub const MAX_RUN_WORKFLOW_NAME: usize = 128;
/// Failed node ids in a `run.context` reply (the first ones).
pub const MAX_RUN_FAILED_NODES: usize = 32;
/// One node id in a `run.context` reply.
pub const MAX_RUN_NODE_ID: usize = 64;
/// Bytes one `random.bytes` call returns at most.
pub const MAX_RANDOM_BYTES: usize = 64;
/// Largest local UTC offset in a `time.now` reply, in minutes either way.
pub const MAX_UTC_OFFSET_MINUTES: i32 = 24 * 60;
/// Largest key state (`dp_state` output, JSON).
pub const MAX_STATE_OUTPUT: usize = 4 << 10;
/// Label and detail of a key state, in characters.
pub const MAX_STATE_TEXT: usize = 32;
/// Badge of a key state, in characters.
pub const MAX_STATE_BADGE: usize = 4;
/// Points of a key state's series.
pub const MAX_STATE_SERIES: usize = 32;
/// `host_call`s one state call may make; more are answered `throttled`.
pub const MAX_STATE_HOST_CALLS: u32 = 8;
/// A state call gets an invocation's fuel divided by this.
pub const STATE_FUEL_DIVISOR: u64 = 10;
