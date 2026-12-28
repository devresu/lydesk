pub mod address;
pub mod code;
pub mod codec;
pub mod crypto;
pub mod discovery;
pub mod protocol;
pub mod relay_proto;
pub mod stun;

pub use address::{
    parse_target, AddressError, ParsedTarget, DEFAULT_DISCOVERY_PORT, DEFAULT_HOST_PORT,
    DEFAULT_RELAY_PORT,
};
pub use code::{codes_equal_ct, generate_code, is_valid_code, normalize_code};
pub use codec::{decode_lz4_rgb_to_rgba, CodecError, FrameEncoder, Rect, TILE_SIZE};
pub use crypto::{
    client_handshake, hash_passcode, host_handshake, verify_passcode, ClientHello, CryptoError,
    EncryptedReader, EncryptedWriter,
};
pub use protocol::{
    sanitize_filename, CursorShape, EncodedFrame, EncodedTile, FramePayload, InputEvent, Message,
    MonitorInfo, MouseButtonKind, ProtocolError, QualityPreset, TileData, LYDESK_PROTO_VERSION,
};
