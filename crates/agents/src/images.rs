// SPDX-License-Identifier: Apache-2.0

//! Images in prompts (#745). A transcript records an image by reference,
//! `coqo-blob:<sha256>` with empty data, and its bytes live once in the
//! store's `prompt_images`. The agent gets the bytes: [`fill`] puts them back
//! just before a prompt goes out.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use coqo_protocol::methods::agents::ContentBlock;
use sha2::{Digest, Sha256};

use crate::error::AgentError;
use crate::store::SessionStore;

/// The most bytes one image may have. Claude takes up to 5 MB an image;
/// the client downscales well below that.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// MIME types an image may have (what Claude takes).
pub const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

type Result<T> = std::result::Result<T, AgentError>;

/// Whether `content` has an image.
pub fn has_images(content: &[ContentBlock]) -> bool {
    content
        .iter()
        .any(|b| matches!(b, ContentBlock::Image { .. }))
}

/// `content` with each image that carries data stored and replaced by a
/// reference. A reference stays as it is if the store has it.
pub fn stash(
    store: &SessionStore,
    content: Vec<ContentBlock>,
    ts: i64,
) -> Result<Vec<ContentBlock>> {
    content
        .into_iter()
        .map(|block| match block {
            ContentBlock::Image {
                mime_type, data, ..
            } if !data.is_empty() => {
                if !IMAGE_TYPES.contains(&mime_type.as_str()) {
                    return Err(invalid(format!(
                        "images must be PNG, JPEG, GIF or WebP, not {mime_type}"
                    )));
                }
                let bytes = STANDARD
                    .decode(data.as_bytes())
                    .map_err(|_| invalid("an image's data isn't base64".into()))?;
                if bytes.len() > MAX_IMAGE_BYTES {
                    return Err(invalid(format!(
                        "an image is {} MB; at most {} MB is allowed",
                        bytes.len().div_ceil(1024 * 1024),
                        MAX_IMAGE_BYTES / (1024 * 1024)
                    )));
                }
                let hash = hex(&Sha256::digest(&bytes));
                store.put_image(&hash, &mime_type, &bytes, ts)?;
                Ok(ContentBlock::image_ref(mime_type, &hash))
            }
            block @ ContentBlock::Image { .. } => match block.image_hash() {
                Some(hash) if store.image(hash)?.is_some() => Ok(block),
                _ => Err(invalid(
                    "an image has neither data nor a stored reference".into(),
                )),
            },
            block => Ok(block),
        })
        .collect()
}

/// `content` with each image reference replaced by its bytes, for the agent.
pub fn fill(store: &SessionStore, content: Vec<ContentBlock>) -> Result<Vec<ContentBlock>> {
    content
        .into_iter()
        .map(|block| {
            let Some(hash) = block.image_hash().map(str::to_owned) else {
                return Ok(block);
            };
            let ContentBlock::Image { data, .. } = &block else {
                return Ok(block);
            };
            if !data.is_empty() {
                return Ok(block);
            }
            let (mime_type, bytes) = store
                .image(&hash)?
                .ok_or_else(|| invalid(format!("no stored image {hash}")))?;
            Ok(ContentBlock::Image {
                mime_type,
                data: STANDARD.encode(bytes),
                uri: None,
            })
        })
        .collect()
}

/// The stored image `hash`, as its MIME type and base64 data.
pub fn load(store: &SessionStore, hash: &str) -> Result<(String, String)> {
    let (mime_type, bytes) = store
        .image(hash)?
        .ok_or_else(|| invalid(format!("no stored image {hash}")))?;
    Ok((mime_type, STANDARD.encode(bytes)))
}

fn invalid(message: String) -> AgentError {
    AgentError::InvalidParams(message)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(data: &[u8]) -> ContentBlock {
        ContentBlock::Image {
            mime_type: "image/png".into(),
            data: STANDARD.encode(data),
            uri: Some("file:///tmp/shot.png".into()),
        }
    }

    #[test]
    fn stash_stores_once_and_fill_restores_the_bytes() {
        let store = SessionStore::open_in_memory().unwrap();
        let content = vec![ContentBlock::text("look"), png(b"pixels"), png(b"pixels")];
        let stashed = stash(&store, content, 1).unwrap();
        let hash = stashed[1].image_hash().unwrap().to_owned();
        assert_eq!(hash.len(), 64);
        assert_eq!(stashed[1], stashed[2]);
        assert!(matches!(&stashed[1], ContentBlock::Image { data, .. } if data.is_empty()));
        assert_eq!(stashed[0], ContentBlock::text("look"));

        let filled = fill(&store, stashed).unwrap();
        assert_eq!(
            filled[1],
            ContentBlock::Image {
                mime_type: "image/png".into(),
                data: STANDARD.encode(b"pixels"),
                uri: None,
            }
        );
        assert_eq!(load(&store, &hash).unwrap().1, STANDARD.encode(b"pixels"));
    }

    #[test]
    fn a_stored_reference_is_kept_and_an_unknown_one_refused() {
        let store = SessionStore::open_in_memory().unwrap();
        let stashed = stash(&store, vec![png(b"a")], 1).unwrap();
        let again = stash(&store, stashed.clone(), 2).unwrap();
        assert_eq!(again, stashed);
        let unknown = ContentBlock::image_ref("image/png", &"0".repeat(64));
        assert!(stash(&store, vec![unknown], 3).is_err());
    }

    #[test]
    fn bad_images_are_refused() {
        let store = SessionStore::open_in_memory().unwrap();
        let svg = ContentBlock::Image {
            mime_type: "image/svg+xml".into(),
            data: STANDARD.encode(b"<svg/>"),
            uri: None,
        };
        assert!(stash(&store, vec![svg], 1).is_err());
        let garbage = ContentBlock::Image {
            mime_type: "image/png".into(),
            data: "not base64!".into(),
            uri: None,
        };
        assert!(stash(&store, vec![garbage], 1).is_err());
        let huge = png(&vec![0; MAX_IMAGE_BYTES + 1]);
        assert!(stash(&store, vec![huge], 1).is_err());
    }
}
