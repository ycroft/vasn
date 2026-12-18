//! Error types for `vasn-tracer` compilation, tracing decode/encode, and serialization.

use core::fmt;

use vasn_compiler::SemaError;
use vasn_value::SpanError;

/// Unified error type returned by [`crate::TracerSession`] operations.
#[derive(Debug)]
pub enum TracerError {
    /// ASN.1 parsing or semantic compilation failed.
    Compile(Box<SemaError>),
    /// Filesystem I/O error (e.g. reading schema or input files).
    Io {
        /// Path or context where I/O failed.
        path: String,
        /// Underlying OS error message.
        message: String,
    },
    /// Named root type was not found in the compiled schema.
    TypeNotFound(String),
    /// Bitstream decoding error at a specific bit offset.
    Decode {
        /// Global bit offset in the PDU where decoding failed.
        bit_offset: u32,
        /// Human-readable error detail.
        message: String,
    },
    /// Bitstream encoding error.
    Encode {
        /// Human-readable error detail.
        message: String,
    },
    /// Bit-span provenance validation failed when finalizing a [`vasn_value::ValueTree`].
    Span(SpanError),
    /// Serialization or deserialization error for VASN-JSON, XER XML, or ASN.1 Value Notation.
    Format {
        /// Format name (`"VASN-JSON"`, `"XER"`, or `"ASN.1"`).
        format: &'static str,
        /// Human-readable error detail.
        message: String,
    },
    /// Invalid hexadecimal input string.
    InvalidHex(String),
}

impl TracerError {
    /// Constructs a decode error with bit offset and message.
    #[inline]
    pub fn decode(bit_offset: u32, message: impl Into<String>) -> Self {
        Self::Decode {
            bit_offset,
            message: message.into(),
        }
    }

    /// Constructs an encode error with message.
    #[inline]
    pub fn encode(message: impl Into<String>) -> Self {
        Self::Encode {
            message: message.into(),
        }
    }

    /// Constructs a format serialization/parsing error.
    #[inline]
    pub fn format(format: &'static str, message: impl Into<String>) -> Self {
        Self::Format {
            format,
            message: message.into(),
        }
    }
}

impl fmt::Display for TracerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(e) => write!(f, "schema compile error: {e}"),
            Self::Io { path, message } => write!(f, "I/O error for '{path}': {message}"),
            Self::TypeNotFound(name) => write!(f, "type '{name}' not found in compiled schema"),
            Self::Decode {
                bit_offset,
                message,
            } => write!(f, "decode error at bit {bit_offset}: {message}"),
            Self::Encode { message } => write!(f, "encode error: {message}"),
            Self::Span(e) => write!(f, "span provenance validation error: {e}"),
            Self::Format { format, message } => write!(f, "{format} format error: {message}"),
            Self::InvalidHex(msg) => write!(f, "invalid hex input: {msg}"),
        }
    }
}

impl std::error::Error for TracerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Compile(e) => Some(e.as_ref()),
            Self::Span(e) => Some(e),
            _ => None,
        }
    }
}

impl From<SemaError> for TracerError {
    fn from(value: SemaError) -> Self {
        Self::Compile(Box::new(value))
    }
}

impl From<SpanError> for TracerError {
    fn from(value: SpanError) -> Self {
        Self::Span(value)
    }
}

impl From<serde_json::Error> for TracerError {
    fn from(value: serde_json::Error) -> Self {
        Self::Format {
            format: "VASN-JSON",
            message: value.to_string(),
        }
    }
}
