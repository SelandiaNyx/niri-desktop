//! Offline sysadmin & encoding reference tools for `omniray_dev`:
//!
//! Decomposed into cohesive submodules:
//! - `cron`: 5-field Vixie Cron humanizer & 8-year next-fire calculator (century leap-year safe).
//! - `dev_calc`: PPI/Wayland scaling, IPv4 contiguous netmask <-> CIDR, frequency <-> period, and radix/base converter.
//! - `dev_formats`: ASCII lowercase `slug` generator, non-backtracking iterative `O(n*m)` `glob` matcher, and bidirectional IEEE-754 `f32` inspector.
//! - `tables`: Bounded HTTP status (RFC 9110/WebDAV/proxy), Linux x86_64 `errno` (with POSIX aliases), and signal lookups.
//! - `unicode_utf8`: Unicode codepoint/scalar inspector (safe labels for Bidi/zero-width chars) and UTF-8 hex encoder.
//! - `ports_and_display`: Common TCP/UDP port reference (IANA bands & keyword search) and display aspect/scaling calculator.
//! - `arch_vercmp`: Pure-Rust exact `libalpm`/Arch `vercmp` comparator (`epoch:pkgver-pkgrel`).
//! - `ref_tools`: Bidirectional MIME <-> extension lookup, safe ASCII `0..=127` inspector, and strict SemVer 2.0.0 comparator.
//! - `crypto_text_tools`: SHA-512 (`ring`), IEEE 802.3 CRC-32 (`flate2::Crc`), and identifier case converter (`snake`/`kebab`/`camel`/`Pascal`/`SCREAMING`).
//! - `data_tools`: IPv4/IPv6 scope classifier & PTR lookup, `u64` bit inspector, and UTF-8 <-> lowercase hex encoder/decoder.
//! - `net_crypto_tools`: IEEE 48-bit MAC & RFC 4291 EUI-64 derivation, offline read-only JWT decoder, and HTML entity encoder/decoder.
//! - `systemd_tools`: Offline POSIX/`sysexits.h`/signal/systemd exit status lookup and `OnCalendar=` calculator.
//! - `text_metrics`: UTF-8/UTF-16 text metrics (`wc`), sanitized ASCII ROT13 cipher (`rot13`), and bidirectional `u128` ms duration converter (`dur`).
//! - `encoding_tools`: RFC 4648 Base32 (`b32`), offline JSON validator/minifier with iterative depth cap (`json`), and canonical bidirectional Roman numeral converter (`roman`).
//! - `math_bit_tools`: Euclidean GCD & checked `u128` LCM (`gcd`), bounded deterministic primality test & factorization (`prime`), and non-echoing Shannon entropy analyzer (`entropy`).
//! - `web_text_tools`: Exact Unicode-scalar Levenshtein distance (`lev`), bidirectional ITU-R M.1677 Morse code (`morse`), and offline RFC 3986 URL decomposer with password redaction (`url`).
//! - `color_net_tools`: Exact WCAG 2.1 color contrast calculator (`contrast`), equal IPv4 CIDR subnet splitter (`subnet`), and offline RFC 3492 Punycode IDN converter (`puny`).
//! - `math_crypto_tools`: Deterministic RFC 4122/9562 UUID v5 (`uuid5`), Bitcoin/IPFS Base58 (`b58`), and exact checked `u128` combinatorics (`comb`).
//! - `sys_codec_tools`: RFC 5952 IPv6 canonical/expanded/prefix inspector (`ip6`), Adobe Ascii85 codec (`b85`), and bitwise/scalar Hamming distance (`ham`).
//! - `net_math_tools`: IPv6 CIDR calculator (`cidr6`), Crockford Base32 ULID codec/generator (`ulid`), and pure stdlib FNV-1a 64/32-bit digest (`fnv`).
//! - `binary_proto_tools`: RFC 9562 UUID v7 codec/generator (`uuid7`), simultaneous CRC-16 digests (`crc16`), and fixed-width hex endianness / IEEE-754 float inspector (`endian`).
//! - `wire_codec_tools`: RFC 4648 §5 unpadded/strict Base64url (`b64u`), LEB128 / Protobuf ZigZag Varint (`varint`), and IPv4 <-> `u32` integer (`ipint`).
//! - `checksum_float_tools`: RFC 1950 Adler-32 / DJB2 / SDBM 32-bit checksums (`adler`), bidirectional IEEE-754 binary64 inspector (`ieee64`), and IPv6 prefix mask/hostmask calculator (`mask6`).
//! - `net_port_fixed_tools`: Fletcher-16 / Fletcher-32 / BSD-16 checksums (`fletcher`), bidirectional IEEE-754 binary16 inspector (`ieee16`), and signed Q16.16 fixed-point converter (`q16`).
//! - `hash_bit_tools`: Simultaneous CRC-8 digests (`crc8`), bidirectional reflected binary Gray code converter (`gray`), and canonical xxHash32 + Murmur3-x86-32 digests (`xxh32`).
//! - `sip_bcd_luhn_tools`: Canonical SipHash-2-4 / SipHash-1-3 digests (`siphash`), packed 8421 BCD converter (`bcd`), and ISO/IEC 7812 Luhn validator / check-digit calculator (`luhn`).
//! - `checkdigit_tools`: Canonical Damm quasigroup check-digit validator/generator (`damm`), ISBN-10 / ISBN-13 validator & bidirectional converter (`isbn`), and GS1 EAN-8 / UPC-A / EAN-13 / GTIN-14 validator & check-digit calculator (`ean`).
//! - `iso_id_tools`: Canonical Verhoeff D5 check-digit validator/generator (`verhoeff`), ISO 13616 / MOD-97-10 IBAN validator (`iban`), and ISO 3779 17-character VIN check-digit validator (`vin`).
//! - `fs_codec_tools`: Castagnoli CRC-32C checksum (`crc32c`), Base62 `u128` codec (`b62`), and ZeroMQ RFC 32 Z85 binary-to-text codec (`z85`).
//! - `hash_radix_tools`: CRC-64/XZ checksum (`crc64`), unsigned 7-bit big-endian MIDI VLQ codec (`vlq`), and Base36 `u128` codec (`b36`).
//! - `wire_geo_tools`: Consistent Overhead Byte Stuffing (`cobs`), base32 Geohash (`geohash`), and basE91 binary-to-text codec (`b91`).
//! - `rfc_codec_tools`: OpenPGP RFC 4880 §6.1 CRC-24 (`crc24`), RFC 9285 Base45 (`b45`), and unpadded Crockford Base32 (`b32c`).
//! - `addr_phonetic_tools`: BIP-173/350 Bech32/Bech32m checksum (`bech32`), Bitcoin Base58Check (`b58c`), and NATO/ICAO phonetic alphabet (`nato`).
//! - `cipher_phonetic_tools`: 8-dot Unicode Braille Patterns (`braille`), American Soundex phonetic code (`soundex`), and 5x5 Polybius square cipher (`polybius`).
//! - `classical_cipher_tools`: ASCII Atbash mirror cipher (`atbash`), classical Vigenere cipher (`vigenere`), and standard 26-letter 5-bit A/B Baconian cipher (`bacon`).
//! - `transposition_cipher_tools`: 5x5 Playfair digraph cipher (`playfair`), lossless UTF-8 zigzag Rail Fence cipher (`railfence`), and 5x5 Tap Code (`tapcode`).
//! - `mono_poly_cipher_tools`: Involutive ASCII ROT47 (`rot47`), Affine mod-26 cipher (`affine`), and reciprocal Beaufort cipher (`beaufort`).
//! - `polygraphic_cipher_tools`: Ragged-column bijective Scytale cylinder transposition (`scytale`), 5x5 Polybius Bifid cipher (`bifid`), and Vigenere Autokey cipher (`autokey`).
//! - `polycube_cipher_tools`: Numeric-key Gronsfeld cipher (`gronsfeld`), reciprocal 13-tableau Porta cipher (`porta`), and 27-symbol 3x3x3 cube Trifid cipher (`trifid`).
//! - `matrix_cipher_tools`: 6x6 ADFGVX cipher (`adfgvx`), 5x5 additive Polybius Nihilist cipher (`nihilist`), and bijective UTF-8 ragged Columnar Transposition cipher (`columnar`).
//! - `grid_cipher_tools`: ASCII Caesar shift (`caesar`), 5x5 Four-Square digraph cipher (`four_square`), and 28-symbol Straddling Checkerboard (`straddling`).
//! - `wire_text_tools`: RFC 2045 Quoted-Printable (`qp`), DJB Netstring (`netstr`), and A=1..Z=26 letter-index cipher (`a1z26`).
//! - `wire_frame_tools`: ASCII Run-Length Encoding (`rle`), BitTorrent Bencode (`bencode`), and two's-complement LRC + XOR BCC (`lrc`).
//! - `embedded_wire_tools`: Intel HEX record codec (`ihex`), NMEA-0183 XOR checksum codec (`nmea`), and ISO 7064 MOD-97-10 check digits (`mod97`).
//! - `tests`, `tests_v5`, `tests_v6`, `tests_v7`, `tests_v8`, `tests_v9`, `tests_v10`, `tests_v11`, `tests_v12`, `tests_v13`, `tests_v14`, `tests_v15`, `tests_v16`, `tests_v17`, `tests_v18`, `tests_v19`, `tests_v20`, `tests_v21`, `tests_v22`, `tests_v23`, `tests_v24`, `tests_v25`, `tests_v26`, `tests_v27`, `tests_v28`, `tests_v29`, `tests_v30`, `tests_v31`, `tests_v32`, `tests_v33`, `tests_v34`, `tests_v35`, `tests_v36`, `tests_v37`, `tests_v38`, `tests_v39`, `tests_v40`, `tests_v41`, `tests_v42`, & `tests_v43`: Unit tests covering century leap cron, Bidi labels, `errno` aliases, ports, aspects, `vercmp`, exit codes, `OnCalendar=`, v6 engineering calculators, v7 MIME/ASCII/SemVer tools, v8 MAC/JWT/HTML tools, v9 IP/bits/hex tools, v10 SHA-512/CRC-32/case tools, v11 slug/glob/IEEE-754 tools, v12 `wc`/`rot13`/`dur` tools, v13 `b32`/`json`/`roman` tools, v14 `gcd`/`prime`/`entropy` tools, v15 `lev`/`morse`/`url` tools, v16 `contrast`/`subnet`/`puny` tools, v17 `uuid5`/`b58`/`comb` tools, v18 `ip6`/`b85`/`ham` tools, v19 `cidr6`/`ulid`/`fnv` tools, v20 `uuid7`/`crc16`/`endian` tools, v21 `b64u`/`varint`/`ipint` tools, v22 `adler`/`ieee64`/`mask6` tools, v23 `fletcher`/`ieee16`/`q16` tools, v24 `crc8`/`gray`/`xxh32` tools, v25 `siphash`/`bcd`/`luhn` tools, v26 `damm`/`isbn`/`ean` tools, v27 `verhoeff`/`iban`/`vin` tools, v28 `crc32c`/`b62`/`z85` tools, v29 `crc64`/`vlq`/`b36` tools, v30 `cobs`/`geohash`/`b91` tools, v31 `crc24`/`b45`/`b32c` tools, v32 `bech32`/`b58c`/`nato` tools, v33 `braille`/`soundex`/`polybius` tools, v34 `atbash`/`vigenere`/`bacon` tools, v35 `playfair`/`railfence`/`tapcode` tools, v36 `rot47`/`affine`/`beaufort` tools, v37 `scytale`/`bifid`/`autokey` tools, v38 `gronsfeld`/`porta`/`trifid` tools, v39 `adfgvx`/`nihilist`/`columnar` tools, v40 `caesar`/`four_square`/`straddling` tools, v41 `qp`/`netstr`/`a1z26` tools, v42 `rle`/`bencode`/`lrc` tools, and v43 `ihex`/`nmea`/`mod97` tools plus Unicode whitespace split safety.
//!
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR tools (`core_tools.rs`) or launcher UI.

mod addr_phonetic_tools;
mod arch_vercmp;
mod binary_proto_tools;
mod checkdigit_tools;
mod checksum_float_tools;
mod cipher_phonetic_tools;
mod classical_cipher_tools;
mod color_net_tools;
mod cron;
mod crypto_text_tools;
mod data_tools;
mod dev_calc;
mod dev_formats;
mod embedded_wire_tools;
mod encoding_tools;
mod fs_codec_tools;
mod grid_cipher_tools;
mod hash_bit_tools;
mod hash_radix_tools;
mod iso_id_tools;
mod math_bit_tools;
mod math_crypto_tools;
mod matrix_cipher_tools;
mod mono_poly_cipher_tools;
mod net_crypto_tools;
mod net_math_tools;
mod net_port_fixed_tools;
mod polycube_cipher_tools;
mod polygraphic_cipher_tools;
mod ports_and_display;
mod ref_tools;
mod rfc_codec_tools;
mod sip_bcd_luhn_tools;
mod sys_codec_tools;
mod systemd_tools;
mod tables;
mod text_metrics;
mod transposition_cipher_tools;
mod unicode_utf8;
mod web_text_tools;
mod wire_codec_tools;
mod wire_frame_tools;
mod wire_geo_tools;
mod wire_text_tools;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v5;
#[cfg(test)]
mod tests_v6;
#[cfg(test)]
mod tests_v7;
#[cfg(test)]
mod tests_v8;
#[cfg(test)]
mod tests_v9;
#[cfg(test)]
mod tests_v10;
#[cfg(test)]
mod tests_v11;
#[cfg(test)]
mod tests_v12;
#[cfg(test)]
mod tests_v13;
#[cfg(test)]
mod tests_v14;
#[cfg(test)]
mod tests_v15;
#[cfg(test)]
mod tests_v16;
#[cfg(test)]
mod tests_v17;
#[cfg(test)]
mod tests_v18;
#[cfg(test)]
mod tests_v19;
#[cfg(test)]
mod tests_v20;
#[cfg(test)]
mod tests_v21;
#[cfg(test)]
mod tests_v22;
#[cfg(test)]
mod tests_v23;
#[cfg(test)]
mod tests_v24;
#[cfg(test)]
mod tests_v25;
#[cfg(test)]
mod tests_v26;
#[cfg(test)]
mod tests_v27;
#[cfg(test)]
mod tests_v28;
#[cfg(test)]
mod tests_v29;
#[cfg(test)]
mod tests_v30;
#[cfg(test)]
mod tests_v31;
#[cfg(test)]
mod tests_v32;
#[cfg(test)]
mod tests_v33;
#[cfg(test)]
mod tests_v34;
#[cfg(test)]
mod tests_v35;
#[cfg(test)]
mod tests_v36;
#[cfg(test)]
mod tests_v37;
#[cfg(test)]
mod tests_v38;
#[cfg(test)]
mod tests_v39;
#[cfg(test)]
mod tests_v40;
#[cfg(test)]
mod tests_v41;
#[cfg(test)]
mod tests_v42;
#[cfg(test)]
mod tests_v43;

pub(super) use addr_phonetic_tools::{eval_b58c, eval_bech32, eval_nato};
pub(crate) use arch_vercmp::alpm_pkg_vercmp;
pub(super) use arch_vercmp::eval_arch_vercmp;
pub(super) use binary_proto_tools::{eval_crc16, eval_endian, eval_uuid7, eval_uuid7_new};
pub(super) use checkdigit_tools::{eval_damm, eval_ean, eval_isbn};
pub(super) use checksum_float_tools::{eval_adler, eval_ieee64, eval_mask6};
pub(super) use cipher_phonetic_tools::{eval_braille, eval_polybius, eval_soundex};
pub(super) use classical_cipher_tools::{eval_atbash, eval_bacon, eval_vigenere};
pub(super) use color_net_tools::{eval_contrast, eval_puny, eval_subnet};
pub(super) use cron::eval_cron;
#[cfg(test)]
pub(super) use cron::eval_cron_at;
pub(super) use crypto_text_tools::{eval_case, eval_crc32, eval_sha512};
pub(super) use data_tools::{eval_bits, eval_hex, eval_ip};
pub(super) use dev_calc::{eval_base, eval_freq, eval_netmask, eval_period, eval_ppi};
pub(super) use dev_formats::{eval_glob, eval_ieee, eval_slug};
pub(super) use embedded_wire_tools::{eval_ihex, eval_mod97, eval_nmea};
pub(super) use encoding_tools::{eval_b32, eval_json, eval_roman};
pub(super) use fs_codec_tools::{eval_b62, eval_crc32c, eval_z85};
pub(super) use grid_cipher_tools::{eval_caesar, eval_four_square, eval_straddling};
pub(super) use hash_bit_tools::{eval_crc8, eval_gray, eval_xxh32};
pub(super) use hash_radix_tools::{eval_b36, eval_crc64, eval_vlq};
pub(super) use iso_id_tools::{eval_iban, eval_verhoeff, eval_vin};
pub(super) use math_bit_tools::{eval_entropy, eval_gcd, eval_prime};
pub(super) use math_crypto_tools::{eval_b58, eval_comb, eval_uuid5};
pub(super) use matrix_cipher_tools::{eval_adfgvx, eval_columnar, eval_nihilist};
pub(super) use mono_poly_cipher_tools::{eval_affine, eval_beaufort, eval_rot47};
pub(super) use net_crypto_tools::{eval_html, eval_jwt, eval_mac};
pub(super) use net_math_tools::{eval_cidr6, eval_fnv, eval_ulid};
pub(super) use net_port_fixed_tools::{eval_fletcher, eval_ieee16, eval_q16};
pub(super) use polycube_cipher_tools::{eval_gronsfeld, eval_porta, eval_trifid};
pub(super) use polygraphic_cipher_tools::{eval_autokey, eval_bifid, eval_scytale};
pub(super) use ports_and_display::{eval_display_aspect, eval_port_lookup};
pub(super) use ref_tools::{eval_ascii, eval_mime, eval_semver};
pub(super) use rfc_codec_tools::{eval_b32c, eval_b45, eval_crc24};
pub(super) use sip_bcd_luhn_tools::{eval_bcd, eval_luhn, eval_siphash};
pub(super) use sys_codec_tools::{eval_b85, eval_ham, eval_ip6};
pub(super) use systemd_tools::{eval_exit_status, eval_oncalendar};
pub(super) use tables::{eval_http_status, eval_linux_errno, eval_linux_signal};
pub(super) use text_metrics::{eval_dur, eval_rot13, eval_wc};
pub(super) use transposition_cipher_tools::{eval_playfair, eval_railfence, eval_tapcode};
pub(super) use unicode_utf8::{eval_unicode_char, eval_utf8_bytes};
pub(super) use web_text_tools::{eval_lev, eval_morse, eval_url};
pub(super) use wire_codec_tools::{eval_b64u, eval_ipint, eval_varint};
pub(super) use wire_frame_tools::{eval_bencode, eval_lrc, eval_rle};
pub(super) use wire_geo_tools::{eval_b91, eval_cobs, eval_geohash};
pub(super) use wire_text_tools::{eval_a1z26, eval_netstr, eval_qp};
