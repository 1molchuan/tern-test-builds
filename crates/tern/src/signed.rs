//! Signed build manifests: what proves a build on build.stencil.so is one
//! Stencil's CI made, whoever could write to the storage behind it.
//!
//! Each build carries `<product>-<version>.manifest`, listing every other
//! file of the build, and `<manifest>.p7s`, a detached CMS `SignedData`
//! (DER) over it made with Stencil Labs, Inc.'s code-signing key
//! (`tools/build/codesign.ts sign-detached`). The build service names
//! both in its answers (`manifest` and `signature`: name, size, SHA-256 and a
//! download link). A manifest is, in UTF-8 with LF line endings:
//!
//! ```text
//! stencil-build-manifest 1
//! product <product>
//! version <version>
//! <sha256, lowercase hex> <size in bytes> <file name>
//! …
//! ```
//!
//! one file line per file, sorted by name. Anything else in it (another
//! header, a blank line, a CR, a byte after the last LF) refuses the build.
//!
//! [`vouch`] downloads both and checks the signature: the certificate of
//! its one signer (by issuer and serial number) must have a public key whose
//! DER `SubjectPublicKeyInfo` has a SHA-256 in [`PINNED`] (pinning stands in
//! for chain validation; the certificate's dates don't matter), its
//! signature over the signed attributes must check with that key (RSA
//! PKCS #1 v1.5 or ECDSA P-256, with SHA-256), the attributes' content type
//! must be `data` and their message digest the manifest's SHA-256. The
//! manifest must then name the product and version offered and list the
//! file installed with the size and SHA-256 offered, which the install
//! checks the bytes it writes against.

use std::{fmt, str};

use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use stencil_encoding::hex;

use crate::account;

/// The SHA-256 (lowercase hex) of the DER `SubjectPublicKeyInfo` of each key
/// a manifest may be signed with; more than one while a key rotates (the
/// new one is added a release before builds are signed with it).
///
/// - `1805…7ad2`: Stencil Labs, Inc.'s code-signing key (RSA 3072, Cloud KMS;
///   certificate issued by SSL.com Code Signing Intermediate CA RSA R1), which
///   signs omp's `SHA256SUMS.txt.p7s` too. Read from omp 19.4.10's release
///   (`can1357/oh-my-pi`, tag `v19.4.10`): `openssl pkcs7 -inform DER -in
///   SHA256SUMS.txt.p7s -print_certs`, then for the Stencil Labs, Inc.
///   certificate `openssl x509 -noout -pubkey | openssl pkey -pubin -outform
///   DER | shasum -a 256`. The leaf of `tools/build/codesign-chain.pem` gives
///   the same.
///
/// `tools/build/upload.sh` reads this list to check a release's signature
/// before publishing it.
pub(crate) const PINNED: &[&str] =
	&["180505705a13dba0720635eca51042e9c266734d6a060a3b36732fb2d5e97ad2"];

/// The largest manifest downloaded: a build lists a few dozen files.
const MANIFEST_MAX: u64 = 1 << 20;

/// The largest signature downloaded: the certificate chain and the
/// timestamp token make about 11 KB.
const SIGNATURE_MAX: u64 = 256 << 10;

/// How long downloading each may take.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// A file of a build as the build service's answer names it (`manifest`,
/// `signature`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Member {
	/// Its file name.
	pub(crate) name:   String,
	/// Its size in bytes.
	pub(crate) size:   u64,
	/// Its SHA-256, hex.
	pub(crate) sha256: String,
	/// A download link to it.
	pub(crate) url:    String,
}

/// A build's signed manifest: the manifest and its signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seal {
	/// `<product>-<version>.manifest`.
	pub(crate) manifest:  Member,
	/// `<product>-<version>.manifest.p7s`.
	pub(crate) signature: Member,
}

impl Seal {
	/// The seal an answer carries: both members, or neither (`None`); one
	/// without the other refuses the build.
	///
	/// # Errors
	/// [`Refusal::Incomplete`].
	pub(crate) fn of(
		manifest: Option<Member>,
		signature: Option<Member>,
	) -> Result<Option<Self>, Refusal> {
		match (manifest, signature) {
			(Some(manifest), Some(signature)) => Ok(Some(Self { manifest, signature })),
			(None, None) => Ok(None),
			_ => Err(Refusal::Incomplete),
		}
	}
}

/// The file a build installs, as offered: what its manifest line must say.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Expected<'a> {
	/// The product on the build service (`tern`, `omp`, …).
	pub(crate) product: &'a str,
	/// The version offered.
	pub(crate) version: &'a str,
	/// The file's name.
	pub(crate) name:    &'a str,
	/// Its size in bytes.
	pub(crate) size:    u64,
	/// Its SHA-256, lowercase hex.
	pub(crate) sha256:  &'a str,
}

/// Why a build isn't taken as Stencil's.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refusal {
	/// The build carries no manifest and signature.
	#[error("it carries no signed manifest")]
	Unsigned,
	/// One of the two without the other.
	#[error("it carries a manifest or a signature without the other")]
	Incomplete,
	/// Downloading the manifest or the signature failed.
	#[error("its signed manifest couldn't be downloaded: {0}")]
	Fetch(String),
	/// The signature isn't a CMS `SignedData` this checks.
	#[error("its manifest's signature is malformed: {0}")]
	Malformed(&'static str),
	/// Signed with a key not in [`PINNED`].
	#[error("its manifest isn't signed with Stencil's key")]
	Unpinned,
	/// The signature doesn't check with the signer's key.
	#[error("its manifest's signature doesn't verify")]
	BadSignature,
	/// The signature is over other content.
	#[error("its signature is for another manifest")]
	Digest,
	/// The manifest isn't one.
	#[error("its manifest is malformed: {0}")]
	Manifest(&'static str),
	/// The manifest is another product's.
	#[error("its manifest is for {found}, not {expected}")]
	Product {
		/// The product offered.
		expected: String,
		/// The manifest's.
		found:    String,
	},
	/// The manifest is another version's.
	#[error("its manifest is for version {found}, not {expected}")]
	Version {
		/// The version offered.
		expected: String,
		/// The manifest's.
		found:    String,
	},
	/// The manifest doesn't list the file.
	#[error("its manifest doesn't list {0}")]
	Missing(String),
	/// The file offered isn't the one the manifest lists.
	#[error("{0} isn't the file its manifest lists")]
	Mismatch(String),
}

/// Downloads `seal`'s manifest and signature and checks that they are
/// signed with a [`PINNED`] key and list `file` as it is offered.
///
/// # Errors
/// Why the build isn't taken.
pub(crate) fn vouch(seal: &Seal, file: Expected<'_>) -> Result<(), Refusal> {
	let manifest = download(&seal.manifest, MANIFEST_MAX)?;
	let signature = download(&seal.signature, SIGNATURE_MAX)?;
	verify(&manifest, &signature)?.check(file)
}

/// The manifest in `manifest`, once `signature` proves it signed with a
/// [`PINNED`] key.
///
/// # Errors
/// Why it isn't taken.
pub(crate) fn verify(manifest: &[u8], signature: &[u8]) -> Result<Manifest, Refusal> {
	signed_by(manifest, signature, &pinned)?;
	Manifest::parse(manifest)
}

/// Whether a key's `SubjectPublicKeyInfo` SHA-256 is [`PINNED`] (in tests,
/// or the test key's).
fn pinned(spki_sha256: &str) -> bool {
	PINNED.contains(&spki_sha256) || test_pinned(spki_sha256)
}

#[cfg(test)]
fn test_pinned(spki_sha256: &str) -> bool {
	spki_sha256 == tests::pinned_test_key()
}

#[cfg(not(test))]
const fn test_pinned(_: &str) -> bool {
	false
}

/// Downloads `member`, at most `max` bytes, checked against its size and
/// SHA-256.
fn download(member: &Member, max: u64) -> Result<Vec<u8>, Refusal> {
	let fail = |e: &dyn fmt::Display| Refusal::Fetch(format!("{}: {e}", member.name));
	if member.size > max {
		return Err(fail(&"too large"));
	}
	let mut response = account::http_agent(Some(FETCH_TIMEOUT))
		.get(&member.url)
		.call()
		.map_err(|e| fail(&e))?;
	let status = response.status().as_u16();
	if status != 200 {
		return Err(fail(&format_args!("status {status}")));
	}
	let bytes = response
		.body_mut()
		.with_config()
		.limit(member.size + 1)
		.read_to_vec()
		.map_err(|e| fail(&e))?;
	if bytes.len() as u64 != member.size
		|| !hex::encode(&Sha256::digest(&bytes)).eq_ignore_ascii_case(&member.sha256)
	{
		return Err(fail(&"doesn't match its checksum"));
	}
	Ok(bytes)
}

// ---------------------------------------------------------------- manifest

/// A manifest's header line.
const MAGIC: &str = "stencil-build-manifest 1";

/// A signed manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Manifest {
	/// The product it is a build of.
	product: String,
	/// The version.
	version: String,
	/// The build's files, sorted by name.
	files:   Vec<Line>,
}

/// A file line of a [`Manifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
	/// Its SHA-256, lowercase hex.
	sha256: String,
	/// Its size in bytes.
	size:   u64,
	/// Its file name.
	name:   String,
}

impl Manifest {
	/// Reads a manifest, refusing anything not exactly in its format.
	///
	/// # Errors
	/// [`Refusal::Manifest`].
	fn parse(bytes: &[u8]) -> Result<Self, Refusal> {
		let bad = Refusal::Manifest;
		let text = str::from_utf8(bytes).map_err(|_| bad("not UTF-8"))?;
		let body = text
			.strip_suffix('\n')
			.ok_or_else(|| bad("no line feed after the last line"))?;
		let mut lines = body.split('\n');
		if lines.next() != Some(MAGIC) {
			return Err(bad("not a version 1 manifest"));
		}
		let mut header = |key: &str| {
			lines
				.next()
				.and_then(|line| line.strip_prefix(key)?.strip_prefix(' '))
				.filter(|value| !value.is_empty() && value.chars().all(|c| c != ' ' && !c.is_control()))
				.map(str::to_owned)
		};
		let product = header("product").ok_or_else(|| bad("no product line"))?;
		let version = header("version").ok_or_else(|| bad("no version line"))?;
		let mut files: Vec<Line> = Vec::new();
		for line in lines {
			let (sha256, rest) = line
				.split_once(' ')
				.ok_or_else(|| bad("a line isn't a file's"))?;
			let (size, name) = rest
				.split_once(' ')
				.ok_or_else(|| bad("a line isn't a file's"))?;
			if !crate::update::is_sha256(sha256) {
				return Err(bad("a file's SHA-256 isn't lowercase hex"));
			}
			let size = (!size.is_empty()
				&& size.bytes().all(|b| b.is_ascii_digit())
				&& (size == "0" || !size.starts_with('0')))
			.then(|| size.parse::<u64>().ok())
			.flatten()
			.ok_or_else(|| bad("a file's size isn't a number"))?;
			if name.is_empty()
				|| name
					.chars()
					.any(|c| c.is_control() || matches!(c, ' ' | '/' | '\\'))
			{
				return Err(bad("a file name isn't plain"));
			}
			if files.last().is_some_and(|last| last.name.as_str() >= name) {
				return Err(bad("the files aren't sorted by name, or one is listed twice"));
			}
			files.push(Line { sha256: sha256.to_owned(), size, name: name.to_owned() });
		}
		if files.is_empty() {
			return Err(bad("it lists no files"));
		}
		Ok(Self { product, version, files })
	}

	/// Checks the manifest is `file`'s product and version and lists it with
	/// its size and SHA-256.
	///
	/// # Errors
	/// Which of them differs.
	pub(crate) fn check(&self, file: Expected<'_>) -> Result<(), Refusal> {
		if self.product != file.product {
			return Err(Refusal::Product {
				expected: file.product.to_owned(),
				found:    self.product.clone(),
			});
		}
		if self.version != file.version {
			return Err(Refusal::Version {
				expected: file.version.to_owned(),
				found:    self.version.clone(),
			});
		}
		let line = self
			.files
			.binary_search_by(|line| line.name.as_str().cmp(file.name))
			.map(|at| &self.files[at])
			.map_err(|_| Refusal::Missing(file.name.to_owned()))?;
		if line.size != file.size || line.sha256 != file.sha256 {
			return Err(Refusal::Mismatch(file.name.to_owned()));
		}
		Ok(())
	}
}

// --------------------------------------------------------------------- CMS

/// DER object identifiers (contents octets).
mod oid {
	/// `id-signedData`, 1.2.840.113549.1.7.2.
	pub(super) const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
	/// `id-data`, 1.2.840.113549.1.7.1.
	pub(super) const DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
	/// `id-contentType`, 1.2.840.113549.1.9.3.
	pub(super) const CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
	/// `id-messageDigest`, 1.2.840.113549.1.9.4.
	pub(super) const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
	/// `id-sha256`, 2.16.840.1.101.3.4.2.1.
	pub(super) const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
	/// `rsaEncryption`, 1.2.840.113549.1.1.1.
	pub(super) const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
	/// `sha256WithRSAEncryption`, 1.2.840.113549.1.1.11.
	pub(super) const RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
	/// `id-ecPublicKey`, 1.2.840.10045.2.1.
	pub(super) const EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
	/// `prime256v1`, 1.2.840.10045.3.1.7.
	pub(super) const P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
	/// `ecdsa-with-SHA256`, 1.2.840.10045.4.3.2.
	pub(super) const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
}

/// DER tags.
mod tag {
	pub(super) const INTEGER: u8 = 0x02;
	pub(super) const BIT_STRING: u8 = 0x03;
	pub(super) const OCTET_STRING: u8 = 0x04;
	pub(super) const OID: u8 = 0x06;
	pub(super) const SEQUENCE: u8 = 0x30;
	pub(super) const SET: u8 = 0x31;
	/// `[0]`, constructed.
	pub(super) const CTX0: u8 = 0xa0;
	/// `[1]`, constructed.
	pub(super) const CTX1: u8 = 0xa1;
}

/// A DER `NULL`, the parameters some algorithm identifiers carry.
const NULL: &[u8] = &[0x05, 0x00];

/// Reads DER elements one after another (definite, minimal lengths and
/// low tag numbers only).
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
	/// The next element: its tag, its contents and its whole encoding.
	fn any(&mut self) -> Result<(u8, &'a [u8], &'a [u8]), Refusal> {
		let bad = Refusal::Malformed("bad DER");
		let all = self.0;
		let Some((&tag, rest)) = all.split_first() else {
			return Err(bad);
		};
		if tag & 0x1f == 0x1f {
			return Err(bad);
		}
		let Some((&first, mut rest)) = rest.split_first() else {
			return Err(bad);
		};
		let len = if first < 0x80 {
			usize::from(first)
		} else {
			let n = usize::from(first & 0x7f);
			if n == 0 || n > 4 || rest.len() < n || rest[0] == 0 {
				return Err(bad);
			}
			let len = rest[..n]
				.iter()
				.fold(0usize, |len, &b| len << 8 | usize::from(b));
			rest = &rest[n..];
			if len < 0x80 {
				return Err(bad);
			}
			len
		};
		if rest.len() < len {
			return Err(bad);
		}
		let header = all.len() - rest.len();
		self.0 = &rest[len..];
		Ok((tag, &rest[..len], &all[..header + len]))
	}

	/// The next element's contents, which must have `tag`.
	fn take(&mut self, tag: u8) -> Result<&'a [u8], Refusal> {
		self.take_whole(tag).map(|(contents, _)| contents)
	}

	/// The next element, which must have `tag`: its contents and whole
	/// encoding.
	fn take_whole(&mut self, tag: u8) -> Result<(&'a [u8], &'a [u8]), Refusal> {
		match self.any()? {
			(found, contents, whole) if found == tag => Ok((contents, whole)),
			_ => Err(Refusal::Malformed("unexpected element")),
		}
	}

	/// The next element's contents when it has `tag`.
	fn optional(&mut self, tag: u8) -> Result<Option<&'a [u8]>, Refusal> {
		if self.0.first() == Some(&tag) {
			self.take(tag).map(Some)
		} else {
			Ok(None)
		}
	}

	/// Checks nothing follows.
	fn end(&self) -> Result<(), Refusal> {
		self
			.0
			.is_empty()
			.then_some(())
			.ok_or(Refusal::Malformed("trailing data"))
	}
}

/// An `AlgorithmIdentifier`'s contents: its OID and its parameters' whole
/// encoding.
fn algorithm(contents: &[u8]) -> Result<(&[u8], Option<&[u8]>), Refusal> {
	let mut der = Der(contents);
	let oid = der.take(tag::OID)?;
	let params = if der.0.is_empty() {
		None
	} else {
		Some(der.any()?.2)
	};
	der.end()?;
	Ok((oid, params))
}

/// Whether algorithm parameters are absent or `NULL`.
fn no_params(params: Option<&[u8]>) -> bool {
	params.is_none_or(|params| params == NULL)
}

/// The single value of an attribute's `SET OF` values, with `tag`.
fn single(values: &[u8], tag: u8) -> Result<&[u8], Refusal> {
	let mut der = Der(values);
	let value = der.take(tag)?;
	der.end()?;
	Ok(value)
}

/// Checks `signature`, a detached CMS `SignedData` (DER), is over `content`
/// by one signer whose key's `SubjectPublicKeyInfo` SHA-256 `pinned` takes.
///
/// # Errors
/// What is wrong with it.
fn signed_by(
	content: &[u8],
	signature: &[u8],
	pinned: &dyn Fn(&str) -> bool,
) -> Result<(), Refusal> {
	let malformed = Refusal::Malformed;
	// ContentInfo ::= SEQUENCE { contentType, [0] EXPLICIT content }
	let mut outer = Der(signature);
	let info = outer.take(tag::SEQUENCE)?;
	outer.end()?;
	let mut info = Der(info);
	if info.take(tag::OID)? != oid::SIGNED_DATA {
		return Err(malformed("not a SignedData"));
	}
	let mut explicit = Der(info.take(tag::CTX0)?);
	info.end()?;
	let signed_data = explicit.take(tag::SEQUENCE)?;
	explicit.end()?;
	// SignedData ::= SEQUENCE { version, digestAlgorithms, encapContentInfo,
	// [0] certificates OPTIONAL, [1] crls OPTIONAL, signerInfos }
	let mut signed_data = Der(signed_data);
	signed_data.take(tag::INTEGER)?;
	signed_data.take(tag::SET)?;
	let mut encapsulated = Der(signed_data.take(tag::SEQUENCE)?);
	if encapsulated.take(tag::OID)? != oid::DATA {
		return Err(malformed("the signed content isn't data"));
	}
	// Detached: no eContent.
	encapsulated.end()?;
	let certificates = signed_data.optional(tag::CTX0)?.unwrap_or_default();
	signed_data.optional(tag::CTX1)?;
	let mut signers = Der(signed_data.take(tag::SET)?);
	signed_data.end()?;
	let signer = signers.take(tag::SEQUENCE)?;
	if signers.end().is_err() {
		return Err(malformed("more than one signer"));
	}

	// SignerInfo ::= SEQUENCE { version, sid, digestAlgorithm,
	// [0] signedAttrs, signatureAlgorithm, signature, [1] unsignedAttrs }
	let mut signer = Der(signer);
	if signer.take(tag::INTEGER)? != [1] {
		return Err(malformed("the signer isn't named by issuer and serial number"));
	}
	let mut sid = Der(signer.take(tag::SEQUENCE)?);
	let (_, issuer) = sid.take_whole(tag::SEQUENCE)?;
	let (_, serial) = sid.take_whole(tag::INTEGER)?;
	sid.end()?;
	let (digest, params) = algorithm(signer.take(tag::SEQUENCE)?)?;
	if digest != oid::SHA256 || !no_params(params) {
		return Err(malformed("the digest isn't SHA-256"));
	}
	let (attributes, attributes_whole) = signer.take_whole(tag::CTX0)?;
	let (signature_algorithm, signature_params) = algorithm(signer.take(tag::SEQUENCE)?)?;
	let signature = signer.take(tag::OCTET_STRING)?;
	signer.optional(tag::CTX1)?;
	signer.end()?;

	let (mut content_type, mut message_digest) = (None, None);
	let mut attributes = Der(attributes);
	while !attributes.0.is_empty() {
		let mut attribute = Der(attributes.take(tag::SEQUENCE)?);
		let kind = attribute.take(tag::OID)?;
		let values = attribute.take(tag::SET)?;
		attribute.end()?;
		let (slot, value_tag) = match kind {
			oid::CONTENT_TYPE => (&mut content_type, tag::OID),
			oid::MESSAGE_DIGEST => (&mut message_digest, tag::OCTET_STRING),
			_ => continue,
		};
		if slot.replace(single(values, value_tag)?).is_some() {
			return Err(malformed("an attribute is there twice"));
		}
	}
	if content_type != Some(oid::DATA) {
		return Err(malformed("the signed content type isn't data"));
	}
	if message_digest != Some(Sha256::digest(content).as_slice()) {
		return Err(Refusal::Digest);
	}

	let spki = signer_key(certificates, issuer, serial)?;
	if !pinned(&hex::encode(&Sha256::digest(spki))) {
		return Err(Refusal::Unpinned);
	}
	// What is signed: the attributes' DER with their SET OF tag.
	let mut signed = Vec::with_capacity(attributes_whole.len());
	signed.push(tag::SET);
	signed.extend_from_slice(&attributes_whole[1..]);
	check_signature(spki, signature_algorithm, signature_params, &signed, signature)
}

/// The DER `SubjectPublicKeyInfo` of the certificate among `certificates`
/// (a `SignedData`'s, contents) with `issuer` and `serial` (whole
/// encodings).
fn signer_key<'a>(
	certificates: &'a [u8],
	issuer: &[u8],
	serial: &[u8],
) -> Result<&'a [u8], Refusal> {
	let mut certificates = Der(certificates);
	while !certificates.0.is_empty() {
		let (kind, certificate, _) = certificates.any()?;
		if kind != tag::SEQUENCE {
			continue;
		}
		// Certificate ::= SEQUENCE { tbsCertificate, … }; TBSCertificate ::=
		// SEQUENCE { [0] version, serialNumber, signature, issuer, validity,
		// subject, subjectPublicKeyInfo, … }
		let mut tbs = Der(Der(certificate).take(tag::SEQUENCE)?);
		tbs.optional(tag::CTX0)?;
		let (_, their_serial) = tbs.take_whole(tag::INTEGER)?;
		tbs.take(tag::SEQUENCE)?;
		let (_, their_issuer) = tbs.take_whole(tag::SEQUENCE)?;
		tbs.take(tag::SEQUENCE)?;
		tbs.take(tag::SEQUENCE)?;
		let (_, spki) = tbs.take_whole(tag::SEQUENCE)?;
		if their_serial == serial && their_issuer == issuer {
			return Ok(spki);
		}
	}
	Err(Refusal::Malformed("the signer's certificate isn't there"))
}

/// Checks `signature` over `signed` with the key in `spki` (a DER
/// `SubjectPublicKeyInfo`) and `algorithm`: RSA PKCS #1 v1.5 or ECDSA on
/// P-256, with SHA-256.
fn check_signature(
	spki: &[u8],
	algorithm_oid: &[u8],
	params: Option<&[u8]>,
	signed: &[u8],
	signature: &[u8],
) -> Result<(), Refusal> {
	let mut key = Der(Der(spki).take(tag::SEQUENCE)?);
	let (kind, curve) = algorithm(key.take(tag::SEQUENCE)?)?;
	let bits = key.take(tag::BIT_STRING)?;
	key.end()?;
	let point = bits
		.strip_prefix(&[0])
		.ok_or(Refusal::Malformed("bad public key"))?;
	match kind {
		oid::RSA if matches!(algorithm_oid, oid::RSA | oid::RSA_SHA256) && no_params(params) => {
			use rsa::{pkcs8::DecodePublicKey as _, signature::Verifier as _};
			let key = rsa::RsaPublicKey::from_public_key_der(spki)
				.map_err(|_| Refusal::Malformed("bad RSA key"))?;
			let signature =
				rsa::pkcs1v15::Signature::try_from(signature).map_err(|_| Refusal::BadSignature)?;
			rsa::pkcs1v15::VerifyingKey::<rsa::sha2::Sha256>::new(key)
				.verify(signed, &signature)
				.map_err(|_| Refusal::BadSignature)
		},
		oid::EC if algorithm_oid == oid::ECDSA_SHA256 && params.is_none() => {
			use p256::ecdsa::signature::Verifier as _;
			let mut on_curve = Der(curve.ok_or(Refusal::Malformed("no curve"))?);
			if on_curve.take(tag::OID)? != oid::P256 {
				return Err(Refusal::Malformed("the key isn't on P-256"));
			}
			let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(point)
				.map_err(|_| Refusal::Malformed("bad P-256 key"))?;
			key.verify(signed, &ecdsa_signature(signature)?)
				.map_err(|_| Refusal::BadSignature)
		},
		_ => Err(Refusal::Malformed("unsupported key or signature algorithm")),
	}
}

/// An ECDSA P-256 signature from its DER `ECDSA-Sig-Value`.
fn ecdsa_signature(der: &[u8]) -> Result<p256::ecdsa::Signature, Refusal> {
	let mut outer = Der(der);
	let mut pair = Der(outer.take(tag::SEQUENCE)?);
	outer.end()?;
	let mut bytes = [0; 64];
	for half in bytes.chunks_mut(32) {
		let int = pair.take(tag::INTEGER)?;
		let int = int.strip_prefix(&[0]).unwrap_or(int);
		if int.len() > 32 {
			return Err(Refusal::BadSignature);
		}
		half[32 - int.len()..].copy_from_slice(int);
	}
	pair.end()?;
	p256::ecdsa::Signature::from_slice(&bytes).map_err(|_| Refusal::BadSignature)
}

#[cfg(test)]
pub(crate) mod tests;
