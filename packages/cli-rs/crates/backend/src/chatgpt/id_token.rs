//! OpenAI's production issuer advertises RS256. Key material comes only
//! from the issuer's published JWKS, never from a URL in a token header.
use super::{B64, ISSUER, Result, sha256};
use base64::Engine;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;

const BAD: &str = "Could not verify the ChatGPT identity. Start a new sign-in.";

#[derive(Deserialize)]
pub(super) struct KeySet {
    keys: Vec<Key>,
}

#[derive(Deserialize)]
struct Key {
    kid: String,
    kty: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    n: Option<String>,
    e: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    kid: String,
    alg: String,
    crit: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: u64,
    iat: u64,
    nbf: Option<u64>,
    nonce: String,
    email: Option<String>,
    email_verified: Option<bool>,
    at_hash: Option<String>,
}

fn decode(text: &str) -> Result<Vec<u8>> {
    B64.decode(text).map_err(|_| BAD.into())
}

pub(super) fn verify(
    token: &str,
    keys: &KeySet,
    client: &str,
    nonce: &str,
    access: &str,
    now: u64,
) -> Result<(String, Option<String>)> {
    let (signed, signature) = token.rsplit_once('.').ok_or(BAD)?;
    let (header, payload) = signed.split_once('.').ok_or(BAD)?;
    let header: Header = serde_json::from_slice(&decode(header)?).map_err(|_| BAD)?;
    if header.alg != "RS256" || header.kid.is_empty() || header.crit.is_some() {
        return Err(BAD.into());
    }
    let mut matches = keys.keys.iter().filter(|key| key.kid == header.kid);
    let key = matches.next().ok_or(BAD)?;
    if matches.next().is_some()
        || key.kty != "RSA"
        || key.alg.as_deref().is_some_and(|value| value != "RS256")
        || key.usage.as_deref().is_some_and(|value| value != "sig")
    {
        return Err(BAD.into());
    }
    let public =
        RsaPublicKeyComponents { n: decode(key.n.as_deref().ok_or(BAD)?)?, e: decode(key.e.as_deref().ok_or(BAD)?)? };
    public.verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &decode(signature)?).map_err(|_| BAD)?;
    let claims: Claims = serde_json::from_slice(&decode(payload)?).map_err(|_| BAD)?;
    let audience = match &claims.aud {
        Audience::Single(value) => value == client,
        Audience::Multiple(values) => {
            values.iter().any(|v| v == client) && (values.len() == 1 || claims.azp.as_deref() == Some(client))
        }
    };
    if !audience
        || claims.azp.as_deref().is_some_and(|v| v != client)
        || claims.iss != ISSUER
        || claims.sub.trim().is_empty()
        || claims.nonce != nonce
        || claims.iat > now + 5
        || claims.iat >= claims.exp
        || claims.exp <= now
        || claims.nbf.is_some_and(|nbf| nbf > now + 5)
        || claims.at_hash.is_some_and(|hash| hash != B64.encode(&sha256(access).as_ref()[..16]))
    {
        return Err(BAD.into());
    }
    let email = claims.email.filter(|s| {
        claims.email_verified == Some(true)
            && s.len() <= 254
            && !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_graphic())
    });
    Ok((claims.sub, email))
}
