//! `GET /artefacts/{file}`: a stored artefact, for a remote caller.

use std::os::unix::fs::OpenOptionsExt;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use tokio_util::io::ReaderStream;
use zeta_core::ops::OpError;

use crate::http::{Shared, error_response};

/// `<id>.<ext>`, the extension of the record's own `file`: the bytes the program wrote,
/// served with the record's `media_type`. The request names an id, never a path (the
/// store's record alone says where the bytes are), so `..`, a `/` and a name that is not
/// a record's are each 404. An artefact of a restricted row is answered exactly as an
/// unknown id (404, not 403), like `/captures`.
pub(crate) async fn file(State(st): State<Shared>, Path(file): Path<String>) -> Response {
    let not_found = || {
        error_response(
            StatusCode::NOT_FOUND,
            OpError::Other {
                message: format!("no artefact file {file}"),
            },
        )
    };
    let Some((id, ext)) = file.rsplit_once('.') else {
        return not_found();
    };
    let Some(rec) = st
        .node
        .artefacts()
        .get(id)
        .filter(|r| r.access != Some(zeta_core::modes::Access::Restricted))
    else {
        return not_found();
    };
    // The name asked for is the record's own: its id, and its file's extension.
    let own = rec
        .file
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map_or("", |(_, e)| e);
    if ext != own {
        return not_found();
    }
    match open_own(&rec.path) {
        Ok((file, len)) => (
            [
                (CONTENT_TYPE, rec.media_type.clone()),
                (CONTENT_LENGTH, len.to_string()),
            ],
            Body::from_stream(ReaderStream::new(file)),
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

/// The record's own file, and no other: the open never follows a symlink, so a
/// stored file replaced by one is not served, whatever outside file it points
/// at, and what it opens must be a regular file — a directory in place of the
/// stored file is a 404, not an answer whose body fails to read. Its length,
/// for the answer's `Content-Length`.
///
/// A symlink in the artefacts directory, or in a parent of it, is out of
/// scope: only the node's own user can place one there, and an operator may
/// legitimately symlink a state directory onto another disk.
fn open_own(path: &std::path::Path) -> std::io::Result<(tokio::fs::File, u64)> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok((tokio::fs::File::from(file), meta.len()))
}
