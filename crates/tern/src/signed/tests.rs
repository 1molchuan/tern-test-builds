//! Signed manifests: the real signer's signature, and every refusal on
//! signatures made with a test key (pinned in tests only).

use std::{fmt::Write as _, sync::LazyLock};

use p256::ecdsa::{SigningKey, signature::Signer as _};

use super::*;

/// omp 19.4.10's `SHA256SUMS.txt` and its `.p7s` (`can1357/oh-my-pi`
/// release `v19.4.10`), signed with Stencil Labs, Inc.'s key.
const SUMS: &[u8] = include_bytes!("../../tests/fixtures/signed/SHA256SUMS.txt");
const SUMS_P7S: &[u8] = include_bytes!("../../tests/fixtures/signed/SHA256SUMS.txt.p7s");

/// The key tests sign with, pinned under `cfg(test)` ([`test_pinned`]).
static KEY: LazyLock<SigningKey> = LazyLock::new(|| SigningKey::from_slice(&[7; 32]).expect("key"));

/// A key no pin names.
static OTHER: LazyLock<SigningKey> =
	LazyLock::new(|| SigningKey::from_slice(&[9; 32]).expect("key"));

/// The [`KEY`]'s `SubjectPublicKeyInfo` SHA-256.
pub fn pinned_test_key() -> &'static str {
	static PIN: LazyLock<String> = LazyLock::new(|| hex::encode(&Sha256::digest(spki(&KEY))));
	&PIN
}

fn tlv(tag: u8, contents: &[u8]) -> Vec<u8> {
	let mut out = vec![tag];
	let len = contents.len();
	if len < 0x80 {
		out.push(len as u8);
	} else {
		let bytes = len.to_be_bytes();
		let skip = bytes.iter().take_while(|&&b| b == 0).count();
		out.push(0x80 | (bytes.len() - skip) as u8);
		out.extend_from_slice(&bytes[skip..]);
	}
	out.extend_from_slice(contents);
	out
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
	parts.concat()
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
	tlv(tag::SEQUENCE, &cat(parts))
}

fn oid(oid: &[u8]) -> Vec<u8> {
	tlv(tag::OID, oid)
}

/// A DER INTEGER of the big-endian unsigned `bytes`.
fn integer(bytes: &[u8]) -> Vec<u8> {
	let trimmed = &bytes[bytes
		.iter()
		.take_while(|&&b| b == 0)
		.count()
		.min(bytes.len() - 1)..];
	let mut contents = Vec::new();
	if trimmed[0] & 0x80 != 0 {
		contents.push(0);
	}
	contents.extend_from_slice(trimmed);
	tlv(tag::INTEGER, &contents)
}

fn spki(key: &SigningKey) -> Vec<u8> {
	let point = key.verifying_key().to_sec1_point(false);
	let bits = cat(&[&[0], point.as_bytes()]);
	seq(&[&seq(&[&oid(oid::EC), &oid(oid::P256)]), &tlv(tag::BIT_STRING, &bits)])
}

fn name(cn: &str) -> Vec<u8> {
	let attribute = seq(&[&oid(&[0x55, 0x04, 0x03]), &tlv(0x0c, cn.as_bytes())]);
	seq(&[&tlv(tag::SET, &attribute)])
}

/// How [`forge`] makes a signature.
struct Forge<'a> {
	/// Whose certificate the signer names.
	certified:    &'a SigningKey,
	/// Who signs.
	signer:       &'a SigningKey,
	/// The signed content type.
	content_type: &'a [u8],
	/// What the message digest is of.
	digest_of:    Option<&'a [u8]>,
}

impl Forge<'_> {
	fn honest() -> Self {
		Forge { certified: &KEY, signer: &KEY, content_type: oid::DATA, digest_of: None }
	}
}

/// A detached CMS `SignedData` over `content` as `forge` says.
fn forge(content: &[u8], forge: &Forge<'_>) -> Vec<u8> {
	let issuer = name("Stencil Test CA");
	let serial = integer(&[0x42, 0x17]);
	let alg = seq(&[&oid(oid::ECDSA_SHA256)]);
	let validity = seq(&[&tlv(0x17, b"250101000000Z"), &tlv(0x17, b"270101000000Z")]);
	let tbs = seq(&[
		&tlv(tag::CTX0, &integer(&[2])),
		&serial,
		&alg,
		&issuer,
		&validity,
		&name("Stencil Test"),
		&spki(forge.certified),
	]);
	let certificate = seq(&[&tbs, &alg, &tlv(tag::BIT_STRING, &[0])]);
	let digest = Sha256::digest(forge.digest_of.unwrap_or(content));
	let attributes = cat(&[
		&seq(&[&oid(oid::CONTENT_TYPE), &tlv(tag::SET, &oid(forge.content_type))]),
		&seq(&[&oid(oid::MESSAGE_DIGEST), &tlv(tag::SET, &tlv(tag::OCTET_STRING, &digest))]),
	]);
	let signature: p256::ecdsa::Signature = forge.signer.sign(&tlv(tag::SET, &attributes));
	let (r, s) = signature.split_bytes();
	let signature = seq(&[&integer(&r), &integer(&s)]);
	let signer = seq(&[
		&integer(&[1]),
		&seq(&[&issuer, &serial]),
		&seq(&[&oid(oid::SHA256)]),
		&tlv(tag::CTX0, &attributes),
		&alg,
		&tlv(tag::OCTET_STRING, &signature),
	]);
	let signed_data = seq(&[
		&integer(&[1]),
		&tlv(tag::SET, &seq(&[&oid(oid::SHA256)])),
		&seq(&[&oid(oid::DATA)]),
		&tlv(tag::CTX0, &certificate),
		&tlv(tag::SET, &signer),
	]);
	seq(&[&oid(oid::SIGNED_DATA), &tlv(tag::CTX0, &signed_data)])
}

/// `content` signed with the pinned test key.
pub fn sign(content: &[u8]) -> Vec<u8> {
	forge(content, &Forge::honest())
}

/// The manifest of `product` `version` listing `files` (name, bytes).
pub fn manifest(product: &str, version: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
	let files: Vec<(&str, u64, String)> = files
		.iter()
		.map(|(name, bytes)| (*name, bytes.len() as u64, hex::encode(&Sha256::digest(bytes))))
		.collect();
	listing(product, version, &files)
}

/// The manifest of `product` `version` listing `files` (name, size,
/// SHA-256).
pub fn listing(product: &str, version: &str, files: &[(&str, u64, String)]) -> Vec<u8> {
	let mut files = files.to_vec();
	files.sort_by_key(|(name, ..)| *name);
	let mut out = format!("{MAGIC}\nproduct {product}\nversion {version}\n");
	for (name, size, sha) in files {
		let _ = writeln!(out, "{sha} {size} {name}");
	}
	out.into_bytes()
}

/// The `manifest` and `signature` members of an answer (after a comma)
/// naming `manifest` and `signature` at `base`'s `/signed/m` and
/// `/signed/s`.
pub fn members(base: &str, manifest: &[u8], signature: &[u8]) -> String {
	let member = |name: &str, bytes: &[u8], path: &str| {
		format!(
			r#"{{"name":"{name}","size":{},"sha256":"{}","url":"{base}{path}"}}"#,
			bytes.len(),
			hex::encode(&Sha256::digest(bytes))
		)
	};
	format!(
		r#","manifest":{},"signature":{}"#,
		member("build.manifest", manifest, "/signed/m"),
		member("build.manifest.p7s", signature, "/signed/s")
	)
}

const EXE: &[u8] = b"the executable";

fn expected(sha256: &str) -> Expected<'_> {
	Expected { product: "omp", version: "19.5.0", name: "omp-linux-x64", size: 14, sha256 }
}

fn omp_manifest() -> Vec<u8> {
	manifest("omp", "19.5.0", &[("omp-linux-x64", EXE), ("omp-darwin-arm64", b"other")])
}

fn exe_sha() -> String {
	hex::encode(&Sha256::digest(EXE))
}

#[test]
fn the_real_signers_signature_checks_against_the_pin() {
	signed_by(SUMS, SUMS_P7S, &|spki| PINNED.contains(&spki)).expect("signed by Stencil");
	assert_eq!(signed_by(SUMS, SUMS_P7S, &|_| false), Err(Refusal::Unpinned));
	let mut tampered = SUMS.to_vec();
	tampered[0] ^= 1;
	assert_eq!(signed_by(&tampered, SUMS_P7S, &|spki| PINNED.contains(&spki)), Err(Refusal::Digest));
	let trailing = cat(&[SUMS_P7S, &[0]]);
	assert!(matches!(
		signed_by(SUMS, &trailing, &|spki| PINNED.contains(&spki)),
		Err(Refusal::Malformed(_))
	));
	// Not a manifest: its signature holds, its content doesn't.
	assert!(matches!(verify(SUMS, SUMS_P7S), Err(Refusal::Manifest(_))));
}

#[test]
fn a_signed_manifest_vouches_for_the_file_it_lists() {
	let manifest = omp_manifest();
	let sha = exe_sha();
	verify(&manifest, &sign(&manifest))
		.expect("verified")
		.check(expected(&sha))
		.expect("listed");
}

#[test]
fn a_signature_by_another_key_is_refused() {
	let manifest = omp_manifest();
	let unpinned = Forge { certified: &OTHER, signer: &OTHER, ..Forge::honest() };
	assert_eq!(verify(&manifest, &forge(&manifest, &unpinned)), Err(Refusal::Unpinned));
	// The pinned key's certificate, someone else's signature.
	let impostor = Forge { signer: &OTHER, ..Forge::honest() };
	assert_eq!(verify(&manifest, &forge(&manifest, &impostor)), Err(Refusal::BadSignature));
}

#[test]
fn a_tampered_manifest_is_refused() {
	let manifest = omp_manifest();
	let signature = sign(&manifest);
	let mut tampered = manifest.clone();
	let at = tampered.len() - 3;
	tampered[at] ^= 1;
	assert_eq!(verify(&tampered, &signature), Err(Refusal::Digest));
	// A digest of other bytes, properly signed: still not this manifest's.
	let other = Forge { digest_of: Some(b"something else"), ..Forge::honest() };
	assert_eq!(verify(&manifest, &forge(&manifest, &other)), Err(Refusal::Digest));
	let not_data = Forge { content_type: oid::SIGNED_DATA, ..Forge::honest() };
	assert!(matches!(verify(&manifest, &forge(&manifest, &not_data)), Err(Refusal::Malformed(_))));
	assert!(matches!(
		verify(&manifest, &signature[..signature.len() - 1]),
		Err(Refusal::Malformed(_))
	));
}

#[test]
fn a_manifest_of_another_build_is_refused() {
	let sha = exe_sha();
	let check = |manifest: Vec<u8>, file: Expected<'_>| {
		verify(&manifest, &sign(&manifest))
			.expect("verified")
			.check(file)
	};
	assert!(matches!(
		check(manifest("tern", "19.5.0", &[("omp-linux-x64", EXE)]), expected(&sha)),
		Err(Refusal::Product { .. })
	));
	assert!(matches!(
		check(manifest("omp", "19.4.10", &[("omp-linux-x64", EXE)]), expected(&sha)),
		Err(Refusal::Version { .. })
	));
	assert_eq!(
		check(manifest("omp", "19.5.0", &[("omp-darwin-arm64", EXE)]), expected(&sha)),
		Err(Refusal::Missing(String::from("omp-linux-x64")))
	);
	let bigger = Expected { size: 15, ..expected(&sha) };
	assert!(matches!(check(omp_manifest(), bigger), Err(Refusal::Mismatch(_))));
	let other_sha = "0".repeat(64);
	assert!(matches!(check(omp_manifest(), expected(&other_sha)), Err(Refusal::Mismatch(_))));
}

#[test]
fn anything_but_the_manifest_format_is_refused() {
	let sha = exe_sha();
	let line = format!("{sha} 14 omp-linux-x64\n");
	let head = "stencil-build-manifest 1\nproduct omp\nversion 19.5.0\n";
	assert!(Manifest::parse(format!("{head}{line}").as_bytes()).is_ok());
	for bad in [
		format!("{head}{line}x"),
		format!("{head}{}", line.trim_end()),
		format!("{head}{line}\n"),
		format!("{head}channel stable\n{line}"),
		format!("{}{}", head.replace('\n', "\r\n"), line),
		format!("stencil-build-manifest 2\nproduct omp\nversion 19.5.0\n{line}"),
		format!("stencil-build-manifest 1\nversion 19.5.0\nproduct omp\n{line}"),
		String::from(head),
		format!("{head}{sha} 014 omp-linux-x64\n"),
		format!("{head}{sha} 14  omp-linux-x64\n"),
		format!("{head}{} 14 omp-linux-x64\n", sha.to_ascii_uppercase()),
		format!("{head}{sha} 14 ../omp-linux-x64\n"),
		format!("{head}{line}{line}"),
		format!("{head}{sha} 1 z\n{sha} 1 a\n"),
	] {
		assert!(matches!(Manifest::parse(bad.as_bytes()), Err(Refusal::Manifest(_))), "{bad:?}");
	}
}

#[test]
fn a_seal_needs_both_files() {
	let member = Member {
		name:   String::from("omp-19.5.0.manifest"),
		size:   1,
		sha256: "0".repeat(64),
		url:    String::from("https://dl/x"),
	};
	assert_eq!(Seal::of(None, None), Ok(None));
	assert_eq!(Seal::of(Some(member.clone()), None), Err(Refusal::Incomplete));
	assert_eq!(Seal::of(None, Some(member)), Err(Refusal::Incomplete));
}
