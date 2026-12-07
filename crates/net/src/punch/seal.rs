//! End-to-end encryption for punch offers carried by the relay.
//!
//! A knock is private to the host but does not authenticate the client. The
//! answer uses the host's static identity key as well as an ephemeral exchange,
//! so the relay cannot forge the host's offer.

use std::fmt;

use aes_gcm::{
	Aes256Gcm, KeyInit,
	aead::{AeadInOut, inout::InOutBuf},
};
use curve25519_dalek::{MontgomeryPoint, constants::X25519_BASEPOINT};
use ed25519_dalek::VerifyingKey;
use sha2::{Digest, Sha256};

use crate::{
	NodeId,
	relay::{RelayIdentity, proto::MAX_SIGNAL},
};

const VERSION: u8 = 0x01;
const HEADER_LEN: usize = 1 + 32 + 12;
const TAG_LEN: usize = 16;
const KNOCK: &[u8] = b"stencil-punch-seal-v1\0knock\0";
const ANSWER: &[u8] = b"stencil-punch-seal-v1\0answer\0";
const KNOCK_AAD_LEN: usize = KNOCK.len() + 3 * 32;
const ANSWER_AAD_LEN: usize = ANSWER.len() + 4 * 32;

/// Bytes added by sealing: version, ephemeral public key, nonce and tag.
pub const OVERHEAD: usize = HEADER_LEN + TAG_LEN;

/// Why a punch offer could not be sealed or opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
	/// The system could not supply random bytes.
	#[error("could not generate random bytes for a punch offer")]
	Random,
	/// The host node ID was not a valid Ed25519 public key.
	#[error("invalid host Ed25519 public key")]
	InvalidKey,
	/// A public key yielded an all-zero shared secret.
	#[error("low-order punch offer public key")]
	LowOrderPoint,
	/// The envelope lacked a complete header and tag.
	#[error("punch offer is shorter than its envelope")]
	TooShort,
	/// The envelope version is not supported.
	#[error("unsupported punch offer version")]
	UnsupportedVersion,
	/// The envelope exceeds the relay's signal limit.
	#[error("punch offer exceeds the relay signal limit")]
	TooLong,
	/// The ciphertext did not authenticate under the expected key and context.
	#[error("punch offer authentication failed")]
	Decrypt,
}

/// The client's one-use X25519 key, retained from sealing a knock until its
/// answer arrives.
pub struct EphemeralKey {
	secret: [u8; 32],
	public: [u8; 32],
}

impl EphemeralKey {
	fn generate() -> Result<Self, SealError> {
		let mut key = Self { secret: [0; 32], public: [0; 32] };
		getrandom::fill(&mut key.secret).map_err(|_| SealError::Random)?;
		key.public = X25519_BASEPOINT.mul_clamped(key.secret).to_bytes();
		Ok(key)
	}
}

impl Drop for EphemeralKey {
	fn drop(&mut self) {
		for byte in &mut self.secret {
			// SAFETY: Each byte is exclusively borrowed from this live array.
			unsafe { std::ptr::write_volatile(byte, 0) };
		}
	}
}

impl fmt::Debug for EphemeralKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("EphemeralKey").finish_non_exhaustive()
	}
}

/// Seals a knock to the host and returns the ephemeral key needed to open its
/// answer.
pub fn seal_knock(
	host: &NodeId,
	client: &NodeId,
	plaintext: &[u8],
) -> Result<(Vec<u8>, EphemeralKey), SealError> {
	check_plaintext_len(plaintext)?;
	let host_x = host_point(host)?;
	let eph = EphemeralKey::generate()?;
	let shared = agree(&host_x, eph.secret)?;
	let (key, aad) = knock_material(&eph.public, &host_x, host, client, &shared);
	Ok((encrypt(&key, &aad, &eph.public, plaintext)?, eph))
}

/// Opens a knock and returns its plaintext and the client's ephemeral public
/// key needed to seal the answer.
pub fn open_knock(
	host: &RelayIdentity,
	client: &NodeId,
	sealed: &[u8],
) -> Result<(Vec<u8>, [u8; 32]), SealError> {
	let envelope = Envelope::parse(sealed)?;
	let host_key = host.signing_key();
	let host_x = host_key.verifying_key().to_montgomery();
	let shared = agree(&MontgomeryPoint(*envelope.public), host_key.to_scalar_bytes())?;
	let (key, aad) = knock_material(envelope.public, &host_x, &host.id(), client, &shared);
	Ok((envelope.decrypt(&key, &aad)?, *envelope.public))
}

/// Seals an answer to a knock, authenticating it with the host's identity key.
pub fn seal_answer(
	host: &RelayIdentity,
	client: &NodeId,
	client_eph_pk: &[u8; 32],
	plaintext: &[u8],
) -> Result<Vec<u8>, SealError> {
	check_plaintext_len(plaintext)?;
	let eph = EphemeralKey::generate()?;
	let client_pt = MontgomeryPoint(*client_eph_pk);
	let shared_eph = agree(&client_pt, eph.secret)?;
	let shared_auth = agree(&client_pt, host.signing_key().to_scalar_bytes())?;
	let (key, aad) =
		answer_material(&eph.public, client_eph_pk, &host.id(), client, &shared_eph, &shared_auth);
	encrypt(&key, &aad, &eph.public, plaintext)
}

/// Opens the answer to a knock from the expected host and verifies its
/// authenticity.
pub fn open_answer(
	client_eph: &EphemeralKey,
	host: &NodeId,
	client: &NodeId,
	sealed: &[u8],
) -> Result<Vec<u8>, SealError> {
	let envelope = Envelope::parse(sealed)?;
	let shared_eph = agree(&MontgomeryPoint(*envelope.public), client_eph.secret)?;
	let shared_auth = agree(&host_point(host)?, client_eph.secret)?;
	let (key, aad) =
		answer_material(envelope.public, &client_eph.public, host, client, &shared_eph, &shared_auth);
	envelope.decrypt(&key, &aad)
}

const fn check_plaintext_len(plaintext: &[u8]) -> Result<(), SealError> {
	if plaintext.len() > MAX_SIGNAL - OVERHEAD {
		return Err(SealError::TooLong);
	}
	Ok(())
}

fn host_point(host: &NodeId) -> Result<MontgomeryPoint, SealError> {
	Ok(VerifyingKey::from_bytes(&host.0)
		.map_err(|_| SealError::InvalidKey)?
		.to_montgomery())
}

fn agree(point: &MontgomeryPoint, secret: [u8; 32]) -> Result<[u8; 32], SealError> {
	let shared = point.mul_clamped(secret).to_bytes();
	if shared.iter().fold(0, |acc, &byte| acc | byte) == 0 {
		return Err(SealError::LowOrderPoint);
	}
	Ok(shared)
}

fn knock_material(
	eph: &[u8; 32],
	host_x: &MontgomeryPoint,
	host: &NodeId,
	client: &NodeId,
	shared: &[u8; 32],
) -> ([u8; 32], [u8; KNOCK_AAD_LEN]) {
	let key = derive(KNOCK, &[eph, host_x.as_bytes(), &client.0, &host.0, shared]);
	let aad = associated_data(KNOCK, &[&client.0, &host.0, eph]);
	(key, aad)
}

fn answer_material(
	host_eph: &[u8; 32],
	client_eph: &[u8; 32],
	host: &NodeId,
	client: &NodeId,
	shared_eph: &[u8; 32],
	shared_auth: &[u8; 32],
) -> ([u8; 32], [u8; ANSWER_AAD_LEN]) {
	let key = derive(ANSWER, &[host_eph, client_eph, &host.0, &client.0, shared_eph, shared_auth]);
	let aad = associated_data(ANSWER, &[&host.0, &client.0, client_eph, host_eph]);
	(key, aad)
}

fn derive(domain: &[u8], fields: &[&[u8; 32]]) -> [u8; 32] {
	let mut digest = Sha256::new().chain_update(domain);
	for &field in fields {
		digest.update(field);
	}
	digest.finalize().into()
}

fn associated_data<const N: usize>(domain: &[u8], fields: &[&[u8; 32]]) -> [u8; N] {
	let mut aad = [0; N];
	let (prefix, rest) = aad.split_at_mut(domain.len());
	prefix.copy_from_slice(domain);
	for (slot, &field) in rest.as_chunks_mut::<32>().0.iter_mut().zip(fields) {
		slot.copy_from_slice(field);
	}
	aad
}

fn encrypt(
	key: &[u8; 32],
	aad: &[u8],
	public: &[u8; 32],
	plaintext: &[u8],
) -> Result<Vec<u8>, SealError> {
	let mut nonce = [0; 12];
	getrandom::fill(&mut nonce).map_err(|_| SealError::Random)?;
	let mut sealed = Vec::with_capacity(plaintext.len() + OVERHEAD);
	sealed.push(VERSION);
	sealed.extend_from_slice(public);
	sealed.extend_from_slice(&nonce);
	sealed.extend_from_slice(plaintext);
	let tag = Aes256Gcm::new(&(*key).into())
		.encrypt_inout_detached(&nonce.into(), aad, (&mut sealed[HEADER_LEN..]).into())
		.map_err(|_| SealError::TooLong)?;
	sealed.extend_from_slice(&tag);
	Ok(sealed)
}

struct Envelope<'a> {
	public: &'a [u8; 32],
	nonce:  &'a [u8; 12],
	body:   &'a [u8],
	tag:    &'a [u8; TAG_LEN],
}

impl<'a> Envelope<'a> {
	fn parse(sealed: &'a [u8]) -> Result<Self, SealError> {
		if sealed.len() > MAX_SIGNAL {
			return Err(SealError::TooLong);
		}
		let (&[version], rest) = sealed.split_first_chunk::<1>().ok_or(SealError::TooShort)?;
		let (public, rest) = rest.split_first_chunk::<32>().ok_or(SealError::TooShort)?;
		let (nonce, rest) = rest.split_first_chunk::<12>().ok_or(SealError::TooShort)?;
		let (body, tag) = rest
			.split_last_chunk::<TAG_LEN>()
			.ok_or(SealError::TooShort)?;
		if version != VERSION {
			return Err(SealError::UnsupportedVersion);
		}
		Ok(Self { public, nonce, body, tag })
	}

	fn decrypt(&self, key: &[u8; 32], aad: &[u8]) -> Result<Vec<u8>, SealError> {
		let mut plaintext = vec![0; self.body.len()];
		let buffer =
			InOutBuf::new(self.body, &mut plaintext).expect("equal input and output lengths");
		Aes256Gcm::new(&(*key).into())
			.decrypt_inout_detached(&(*self.nonce).into(), aad, buffer, &(*self.tag).into())
			.map_err(|_| SealError::Decrypt)?;
		Ok(plaintext)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn knock_round_trip() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let (sealed, eph) = seal_knock(&host.id(), &client, b"client offer\0").unwrap();
		let (opened, public) = open_knock(&host, &client, &sealed).unwrap();
		assert_eq!(opened, b"client offer\0");
		assert_eq!(public, eph.public);
	}

	#[test]
	fn answer_round_trip() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let (knock, eph) = seal_knock(&host.id(), &client, b"client offer").unwrap();
		let (_, client_pk) = open_knock(&host, &client, &knock).unwrap();
		let answer = seal_answer(&host, &client, &client_pk, b"host offer\0").unwrap();
		assert_eq!(open_answer(&eph, &host.id(), &client, &answer).unwrap(), b"host offer\0");
	}

	#[test]
	fn tampered_ciphertext_fails() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let (mut knock, eph) = seal_knock(&host.id(), &client, b"client offer").unwrap();
		knock[HEADER_LEN] ^= 1;
		assert_eq!(open_knock(&host, &client, &knock), Err(SealError::Decrypt));
		let mut answer = seal_answer(&host, &client, &eph.public, b"host offer").unwrap();
		answer[HEADER_LEN] ^= 1;
		assert_eq!(open_answer(&eph, &host.id(), &client, &answer), Err(SealError::Decrypt));
	}

	#[test]
	fn wrong_host_cannot_open_knock() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let wrong_host = RelayIdentity::ephemeral().unwrap();
		let (knock, _) = seal_knock(&host.id(), &client, b"client offer").unwrap();
		assert_eq!(open_knock(&wrong_host, &client, &knock), Err(SealError::Decrypt));
	}

	#[test]
	fn wrong_host_cannot_forge_answer() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let wrong_host = RelayIdentity::ephemeral().unwrap();
		let (_, eph) = seal_knock(&host.id(), &client, b"client offer").unwrap();
		let answer = seal_answer(&wrong_host, &client, &eph.public, b"forged offer").unwrap();
		assert_eq!(open_answer(&eph, &host.id(), &client, &answer), Err(SealError::Decrypt));
	}

	#[test]
	fn offers_are_bound_to_the_client_node_id() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let wrong_client = RelayIdentity::ephemeral().unwrap().id();
		let (knock, eph) = seal_knock(&host.id(), &client, b"client offer").unwrap();
		assert_eq!(open_knock(&host, &wrong_client, &knock), Err(SealError::Decrypt));
		let answer = seal_answer(&host, &client, &eph.public, b"host offer").unwrap();
		assert_eq!(open_answer(&eph, &host.id(), &wrong_client, &answer), Err(SealError::Decrypt));
	}

	#[test]
	fn enforces_signal_limit() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let payload = vec![0xa5; MAX_SIGNAL - OVERHEAD + 1];
		let (mut knock, eph) =
			seal_knock(&host.id(), &client, &payload[..payload.len() - 1]).unwrap();
		assert_eq!(knock.len(), MAX_SIGNAL);
		assert!(matches!(seal_knock(&host.id(), &client, &payload), Err(SealError::TooLong)));
		assert_eq!(seal_answer(&host, &client, &eph.public, &payload), Err(SealError::TooLong));
		knock.push(0);
		assert_eq!(open_knock(&host, &client, &knock), Err(SealError::TooLong));
	}

	#[test]
	fn rejects_bad_envelopes_and_low_order_keys() {
		let host = RelayIdentity::ephemeral().unwrap();
		let client = RelayIdentity::ephemeral().unwrap().id();
		let (mut knock, eph) = seal_knock(&host.id(), &client, b"").unwrap();
		assert_eq!(open_knock(&host, &client, &knock[..OVERHEAD - 1]), Err(SealError::TooShort));
		knock[0] = 2;
		assert_eq!(open_knock(&host, &client, &knock), Err(SealError::UnsupportedVersion));

		let mut low_order = [0; OVERHEAD];
		low_order[0] = VERSION;
		assert_eq!(open_knock(&host, &client, &low_order), Err(SealError::LowOrderPoint));
		assert_eq!(seal_answer(&host, &client, &[0; 32], b""), Err(SealError::LowOrderPoint));
		assert_eq!(open_answer(&eph, &host.id(), &client, &low_order), Err(SealError::LowOrderPoint));
	}
}
