//! Pure-Rust Omni-Ray Offline Developer & Sysadmin Toolkit (`omniray_dev`).
//!
//! - **What this module owns**:
//!   - Thin dispatcher routing Omni-Ray utility queries to two cohesive leaf modules:
//!     - `core_tools`: POSIX `chmod`, IPv4 CIDR subnetting, Base64, RFC 3986 URL encode/decode,
//!       SHA-256 digest (`ring`), and CSPRNG UUID v4.
//!     - `sysadmin_tools`: 5-field Vixie Cron humanizer & next-fire calculator, RFC 9110 / WebDAV /
//!       proxy HTTP status lookup, Linux x86_64 `errno` & signal tables, Unicode / UTF-8 byte
//!       inspectors, common TCP/UDP port lookup, display aspect/scaling & PPI calculators,
//!       IPv4 netmask <-> CIDR, frequency <-> period, radix/base converter, Arch `vercmp`,
//!       exit status lookup, systemd `OnCalendar=` next-fire calculator, MIME/ASCII/SemVer
//!       reference tools, MAC/EUI-64, offline JWT, & HTML entity tools, IP/bitfield/hex tools,
//!       SHA-512, IEEE CRC-32, & identifier case converter tools, URL slug, iterative glob matcher,
//!       & IEEE-754 `f32` inspector tools, UTF-8/UTF-16 text metrics (`wc`), ASCII ROT13 cipher
//!       (`rot13`), & bidirectional duration converter (`dur`), RFC 4648 Base32 (`b32`), offline
//!       JSON validator/minifier (`json`), & canonical Roman numeral converter (`roman`), and
//!       Euclidean GCD/LCM (`gcd`), deterministic primality/factorization (`prime`), & Shannon
//!       entropy analyzer (`entropy`), and Levenshtein edit distance (`lev`), ITU-R M.1677 Morse
//!       code (`morse`), & offline RFC 3986 URL decomposer (`url`), and WCAG 2.1 contrast ratio
//!       (`contrast`), IPv4 CIDR subnet splitter (`subnet`), & RFC 3492 Punycode IDN (`puny`), and
//!       deterministic RFC 4122/9562 UUID v5 (`uuid5`), Bitcoin/IPFS Base58 (`b58`), & exact checked
//!       `u128` combinatorics (`comb`), and RFC 5952 IPv6 inspector (`ip6`), Adobe Ascii85 (`b85`),
//!       & bitwise/scalar Hamming distance (`ham`), and IPv6 CIDR calculator (`cidr6`), Crockford
//!       Base32 ULID codec/generator (`ulid`), & FNV-1a 64/32-bit digest (`fnv`), and RFC 9562
//!       UUID v7 codec/generator (`uuid7`), simultaneous CRC-16 digests (`crc16`), & fixed-width
//!       hex endianness/float inspector (`endian`), RFC 4648 §5 Base64url (`b64u`),
//!       LEB128/ZigZag varint (`varint`), IPv4 <-> `u32` integer (`ipint`), and RFC 1950
//!       Adler-32/DJB2/SDBM checksums (`adler`), IEEE-754 binary64 inspector (`ieee64`),
//!       IPv6 prefix mask/hostmask calculator (`mask6`), Fletcher-16/32 & BSD-16 checksums
//!       (`fletcher`), IEEE-754 binary16 inspector (`ieee16`), & signed Q16.16 fixed-point (`q16`),
//!       simultaneous CRC-8 digests (`crc8`), reflected binary Gray code (`gray`), & canonical
//!       xxHash32 + Murmur3-x86-32 digests (`xxh32`), SipHash-2-4/1-3 (`siphash`), packed 8421 BCD
//!       (`bcd`), & ISO/IEC 7812 Luhn validator/check-digit calculator (`luhn`), canonical Damm
//!       quasigroup check-digit validator/generator (`damm`), ISBN-10 / ISBN-13 validator &
//!       bidirectional converter (`isbn`), & GS1 EAN-8 / UPC-A / EAN-13 / GTIN-14 validator &
//!       check-digit calculator (`ean`), canonical Verhoeff D5 validator/generator (`verhoeff`),
//!       ISO 13616 / MOD-97-10 IBAN validator (`iban`), & ISO 3779 17-character VIN validator
//!       (`vin`), Castagnoli CRC-32C (`crc32c`), Base62 `u128` codec (`b62`), & ZeroMQ RFC 32 Z85
//!       codec (`z85`), CRC-64/XZ (`crc64`), MIDI 7-bit VLQ (`vlq`), & Base36 `u128` codec (`b36`),
//!       COBS framing (`cobs`), base32 Geohash (`geohash`), & basE91 codec (`b91`), OpenPGP
//!       CRC-24 (`crc24`), RFC 9285 Base45 (`b45`), & Crockford Base32 (`b32c`), BIP-173/350
//!       Bech32/Bech32m (`bech32`), Bitcoin Base58Check (`b58c`), & NATO/ICAO phonetic (`nato`),
//!       8-dot Unicode Braille (`braille`), American Soundex (`soundex`), & 5x5 Polybius
//!       (`polybius`), ASCII Atbash (`atbash`), classical Vigenere (`vigenere`), & 26-letter
//!       5-bit A/B Baconian (`bacon`), 5x5 Playfair (`playfair`), zigzag Rail Fence
//!       (`railfence`), 5x5 Tap Code (`tapcode`), involutive ASCII ROT47 (`rot47`), Affine mod-26
//!       (`affine`), reciprocal Beaufort (`beaufort`), ragged-column Scytale (`scytale`), 5x5
//!       Polybius Bifid (`bifid`), Vigenere Autokey (`autokey`), numeric-key Gronsfeld (`gronsfeld`),
//!       reciprocal Porta (`porta`), 27-symbol cube Trifid (`trifid`), 6x6 ADFGVX (`adfgvx`),
//!       5x5 additive Polybius Nihilist (`nihilist`), & ragged Columnar Transposition (`columnar`),
//!       ASCII Caesar shift (`caesar`), 5x5 Four-Square (`four_square`), & 28-symbol Straddling
//!       Checkerboard (`straddling`), RFC 2045 Quoted-Printable (`qp`), DJB Netstring (`netstr`),
//!       A=1..Z=26 letter-index cipher (`a1z26`), ASCII Run-Length Encoding (`rle`), BitTorrent
//!       Bencode (`bencode`), two's-complement LRC + XOR BCC (`lrc`), Intel HEX record codec
//!       (`ihex`), NMEA-0183 XOR checksum codec (`nmea`), & ISO 7064 MOD-97-10 check digits
//!       (`mod97`).
//! - **Explicitly does NOT own**: Math/unit/timestamp evaluation (`omniray_eval/`), CSS color
//!   parsing (`omniray_colors.rs`), or GTK4 launcher rendering (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocess spawns, zero new Cargo crates.
//!   - `uuid` / `uuid4` / `uuid7` generate fresh IDs when bare; every other sysadmin command
//!     requires `<cmd> <non-empty arg>` so bare words (`"http"`,
//!     `"cron"`, `"signal"`, `"sig"`, `"errno"`, `"char"`, `"utf8"`, `"port"`, `"ports"`,
//!     `"aspect"`, `"res"`, `"vercmp"`, `"exit"`, `"exitcode"`, `"oncal"`, `"oncalendar"`,
//!     `"ppi"`, `"dpi"`, `"mask"`, `"netmask"`, `"freq"`, `"period"`, `"base"`, `"radix"`,
//!     `"mime"`, `"ascii"`, `"semver"`, `"mac"`, `"jwt"`, `"html"`, `"ip"`, `"bits"`, `"hex"`,
//!     `"sha512"`, `"crc32"`, `"case"`, `"slug"`, `"glob"`, `"ieee"`, `"wc"`, `"rot13"`, `"dur"`,
//!     `"b32"`, `"json"`, `"roman"`, `"gcd"`, `"prime"`, `"entropy"`, `"lev"`, `"morse"`, `"url"`,
//!     `"contrast"`, `"subnet"`, `"puny"`, `"uuid5"`, `"b58"`, `"comb"`, `"ip6"`, `"b85"`, `"ham"`,
//!     `"cidr6"`, `"ulid"`, `"fnv"`, `"crc16"`, `"endian"`, `"b64u"`, `"varint"`, `"ipint"`,
//!     `"adler"`, `"ieee64"`, `"mask6"`, `"fletcher"`, `"ieee16"`, `"q16"`, `"crc8"`, `"gray"`,
//!     `"xxh32"`, `"siphash"`, `"bcd"`, `"luhn"`, `"damm"`, `"isbn"`, `"ean"`, `"verhoeff"`,
//!     `"iban"`, `"vin"`, `"crc32c"`, `"b62"`, `"z85"`, `"crc64"`, `"vlq"`, `"b36"`, `"cobs"`,
//!     `"geohash"`, `"b91"`, `"crc24"`, `"b45"`, `"b32c"`, `"bech32"`, `"b58c"`, `"nato"`,
//!     `"braille"`, `"soundex"`, `"polybius"`, `"atbash"`, `"vigenere"`, `"bacon"`,
//!     `"playfair"`, `"railfence"`, `"tapcode"`, `"rot47"`, `"affine"`, `"beaufort"`,
//!     `"scytale"`, `"bifid"`, `"autokey"`, `"gronsfeld"`, `"porta"`, `"trifid"`,
//!     `"adfgvx"`, `"nihilist"`, `"columnar"`, `"caesar"`, `"four_square"`, `"straddling"`,
//!     `"qp"`, `"netstr"`, `"a1z26"`, `"rle"`, `"bencode"`, `"lrc"`, `"ihex"`, `"nmea"`,
//!     `"mod97"`)
//!     never hijack desktop app search.
//!   - Bounded input sizes (`MAX_DEV_INPUT_BYTES = 4096`) and strict non-panicking parsing.

mod core_tools;
mod sysadmin_tools;
#[cfg(test)]
mod tests;

use super::omniray_eval::OmniEvalResult;
pub(crate) use sysadmin_tools::alpm_pkg_vercmp;

pub(super) const MAX_DEV_INPUT_BYTES: usize = 4096;

/// Try evaluating `trimmed` as an offline developer or sysadmin utility command.
pub fn try_eval_dev_tool(trimmed: &str) -> Option<OmniEvalResult> {
    if trimmed.is_empty() || trimmed.len() > MAX_DEV_INPUT_BYTES + 16 {
        return None;
    }

    if trimmed.eq_ignore_ascii_case("uuid") || trimmed.eq_ignore_ascii_case("uuid4") {
        return core_tools::eval_uuid_v4();
    }
    if trimmed.eq_ignore_ascii_case("uuid7") {
        return sysadmin_tools::eval_uuid7_new();
    }

    if let Some((cmd, arg)) = split_cmd_and_arg(trimmed) {
        let lower_cmd = cmd.to_ascii_lowercase();
        match lower_cmd.as_str() {
            "chmod" => return core_tools::eval_chmod(arg.trim()),
            "umask" => return core_tools::eval_umask(arg.trim()),
            "cidr" => {
                return core_tools::eval_ipv4_cidr(arg.trim())
                    .or_else(|| core_tools::eval_ipv6_cidr(arg.trim()));
            }
            "b64" | "base64" => return core_tools::eval_b64_encode(arg),
            "b64dec" | "unbase64" => return core_tools::eval_b64_decode(arg.trim()),
            "urlencode" => return core_tools::eval_url_encode(arg),
            "urldecode" => return core_tools::eval_url_decode(arg.trim()),
            "sha256" => return core_tools::eval_sha256(arg),
            "cron" => return sysadmin_tools::eval_cron(arg.trim()),
            "http" => return sysadmin_tools::eval_http_status(arg.trim()),
            "errno" => return sysadmin_tools::eval_linux_errno(arg.trim()),
            "sig" | "signal" => return sysadmin_tools::eval_linux_signal(arg.trim()),
            "char" | "unicode" => return sysadmin_tools::eval_unicode_char(arg),
            "utf8" => return sysadmin_tools::eval_utf8_bytes(arg),
            "port" | "ports" => return sysadmin_tools::eval_port_lookup(arg.trim()),
            "aspect" | "res" => return sysadmin_tools::eval_display_aspect(arg.trim()),
            "vercmp" => return sysadmin_tools::eval_arch_vercmp(arg.trim()),
            "exit" | "exitcode" => return sysadmin_tools::eval_exit_status(arg.trim()),
            "oncal" | "oncalendar" => return sysadmin_tools::eval_oncalendar(arg.trim()),
            "ppi" | "dpi" => return sysadmin_tools::eval_ppi(arg.trim()),
            "mask" | "netmask" => return sysadmin_tools::eval_netmask(arg.trim()),
            "freq" => return sysadmin_tools::eval_freq(arg.trim()),
            "period" => return sysadmin_tools::eval_period(arg.trim()),
            "base" | "radix" => return sysadmin_tools::eval_base(arg.trim()),
            "mime" => return sysadmin_tools::eval_mime(arg.trim()),
            "ascii" => return sysadmin_tools::eval_ascii(arg.trim()),
            "semver" => return sysadmin_tools::eval_semver(arg.trim()),
            "mac" => return sysadmin_tools::eval_mac(arg.trim()),
            "jwt" => return sysadmin_tools::eval_jwt(arg.trim()),
            "html" => return sysadmin_tools::eval_html(arg.trim()),
            "ip" => return sysadmin_tools::eval_ip(arg.trim()),
            "bits" => return sysadmin_tools::eval_bits(arg.trim()),
            "hex" => return sysadmin_tools::eval_hex(arg.trim()),
            "sha512" => return sysadmin_tools::eval_sha512(arg),
            "crc32" => return sysadmin_tools::eval_crc32(arg),
            "case" => return sysadmin_tools::eval_case(arg),
            "slug" => return sysadmin_tools::eval_slug(arg),
            "glob" => return sysadmin_tools::eval_glob(arg),
            "ieee" => return sysadmin_tools::eval_ieee(arg.trim()),
            "wc" => return sysadmin_tools::eval_wc(arg),
            "rot13" => return sysadmin_tools::eval_rot13(arg),
            "dur" => return sysadmin_tools::eval_dur(arg.trim()),
            "b32" => return sysadmin_tools::eval_b32(arg),
            "json" => return sysadmin_tools::eval_json(arg.trim()),
            "roman" => return sysadmin_tools::eval_roman(arg.trim()),
            "gcd" => return sysadmin_tools::eval_gcd(arg.trim()),
            "prime" => return sysadmin_tools::eval_prime(arg.trim()),
            "entropy" => return sysadmin_tools::eval_entropy(arg),
            "lev" => return sysadmin_tools::eval_lev(arg.trim()),
            "morse" => return sysadmin_tools::eval_morse(arg),
            "url" => return sysadmin_tools::eval_url(arg.trim()),
            "contrast" => return sysadmin_tools::eval_contrast(arg.trim()),
            "subnet" => return sysadmin_tools::eval_subnet(arg.trim()),
            "puny" => return sysadmin_tools::eval_puny(arg.trim()),
            "uuid5" => return sysadmin_tools::eval_uuid5(arg.trim()),
            "b58" => return sysadmin_tools::eval_b58(arg),
            "comb" => return sysadmin_tools::eval_comb(arg.trim()),
            "ip6" => return sysadmin_tools::eval_ip6(arg.trim()),
            "b85" => return sysadmin_tools::eval_b85(arg),
            "ham" => return sysadmin_tools::eval_ham(arg.trim()),
            "cidr6" => return sysadmin_tools::eval_cidr6(arg.trim()),
            "ulid" => return sysadmin_tools::eval_ulid(arg.trim()),
            "fnv" => return sysadmin_tools::eval_fnv(arg),
            "uuid7" => return sysadmin_tools::eval_uuid7(arg.trim()),
            "crc16" => return sysadmin_tools::eval_crc16(arg),
            "endian" => return sysadmin_tools::eval_endian(arg.trim()),
            "b64u" => return sysadmin_tools::eval_b64u(arg),
            "varint" => return sysadmin_tools::eval_varint(arg.trim()),
            "ipint" => return sysadmin_tools::eval_ipint(arg.trim()),
            "adler" => return sysadmin_tools::eval_adler(arg),
            "ieee64" => return sysadmin_tools::eval_ieee64(arg.trim()),
            "mask6" => return sysadmin_tools::eval_mask6(arg.trim()),
            "fletcher" => return sysadmin_tools::eval_fletcher(arg),
            "ieee16" => return sysadmin_tools::eval_ieee16(arg.trim()),
            "q16" => return sysadmin_tools::eval_q16(arg.trim()),
            "crc8" => return sysadmin_tools::eval_crc8(arg),
            "gray" => return sysadmin_tools::eval_gray(arg.trim()),
            "xxh32" => return sysadmin_tools::eval_xxh32(arg),
            "siphash" => return sysadmin_tools::eval_siphash(arg),
            "bcd" => return sysadmin_tools::eval_bcd(arg.trim()),
            "luhn" => return sysadmin_tools::eval_luhn(arg.trim()),
            "damm" => return sysadmin_tools::eval_damm(arg.trim()),
            "isbn" => return sysadmin_tools::eval_isbn(arg.trim()),
            "ean" => return sysadmin_tools::eval_ean(arg.trim()),
            "verhoeff" => return sysadmin_tools::eval_verhoeff(arg.trim()),
            "iban" => return sysadmin_tools::eval_iban(arg.trim()),
            "vin" => return sysadmin_tools::eval_vin(arg.trim()),
            "crc32c" => return sysadmin_tools::eval_crc32c(arg),
            "b62" => return sysadmin_tools::eval_b62(arg.trim()),
            "z85" => return sysadmin_tools::eval_z85(arg),
            "crc64" => return sysadmin_tools::eval_crc64(arg),
            "vlq" => return sysadmin_tools::eval_vlq(arg.trim()),
            "b36" => return sysadmin_tools::eval_b36(arg.trim()),
            "cobs" => return sysadmin_tools::eval_cobs(arg),
            "geohash" => return sysadmin_tools::eval_geohash(arg.trim()),
            "b91" => return sysadmin_tools::eval_b91(arg),
            "crc24" => return sysadmin_tools::eval_crc24(arg),
            "b45" => return sysadmin_tools::eval_b45(arg),
            "b32c" => return sysadmin_tools::eval_b32c(arg),
            "bech32" => return sysadmin_tools::eval_bech32(arg.trim()),
            "b58c" => return sysadmin_tools::eval_b58c(arg),
            "nato" => return sysadmin_tools::eval_nato(arg.trim()),
            "braille" => return sysadmin_tools::eval_braille(arg.trim()),
            "soundex" => return sysadmin_tools::eval_soundex(arg.trim()),
            "polybius" => return sysadmin_tools::eval_polybius(arg.trim()),
            "atbash" => return sysadmin_tools::eval_atbash(arg.trim()),
            "vigenere" => return sysadmin_tools::eval_vigenere(arg.trim()),
            "bacon" => return sysadmin_tools::eval_bacon(arg.trim()),
            "playfair" => return sysadmin_tools::eval_playfair(arg.trim()),
            "railfence" => return sysadmin_tools::eval_railfence(arg.trim()),
            "tapcode" => return sysadmin_tools::eval_tapcode(arg.trim()),
            "rot47" => return sysadmin_tools::eval_rot47(arg),
            "affine" => return sysadmin_tools::eval_affine(arg),
            "beaufort" => return sysadmin_tools::eval_beaufort(arg),
            "scytale" => return sysadmin_tools::eval_scytale(arg),
            "bifid" => return sysadmin_tools::eval_bifid(arg),
            "autokey" => return sysadmin_tools::eval_autokey(arg),
            "gronsfeld" => return sysadmin_tools::eval_gronsfeld(arg),
            "porta" => return sysadmin_tools::eval_porta(arg),
            "trifid" => return sysadmin_tools::eval_trifid(arg),
            "adfgvx" => return sysadmin_tools::eval_adfgvx(arg),
            "nihilist" => return sysadmin_tools::eval_nihilist(arg),
            "columnar" => return sysadmin_tools::eval_columnar(arg),
            "caesar" => return sysadmin_tools::eval_caesar(arg),
            "four_square" => return sysadmin_tools::eval_four_square(arg),
            "straddling" => return sysadmin_tools::eval_straddling(arg),
            "qp" => return sysadmin_tools::eval_qp(arg),
            "netstr" => return sysadmin_tools::eval_netstr(arg),
            "a1z26" => return sysadmin_tools::eval_a1z26(arg),
            "rle" => return sysadmin_tools::eval_rle(arg),
            "bencode" => return sysadmin_tools::eval_bencode(arg),
            "lrc" => return sysadmin_tools::eval_lrc(arg),
            "ihex" => return sysadmin_tools::eval_ihex(arg),
            "nmea" => return sysadmin_tools::eval_nmea(arg),
            "mod97" => return sysadmin_tools::eval_mod97(arg),
            _ => {}
        }
    }

    // Bare IPv4 / IPv6 CIDR notation without `cidr ` prefix (e.g. `192.168.1.10/24`, `fe80::42/10`).
    if !trimmed.contains(char::is_whitespace) && trimmed.contains('/') {
        return core_tools::eval_ipv4_cidr(trimmed)
            .or_else(|| core_tools::eval_ipv6_cidr(trimmed));
    }

    // Strict HiDPI logical viewport notation (`3840x2160 @ 1.25`, `2560x1440 @ 150%`).
    if trimmed.contains('@') {
        return core_tools::eval_hidpi_viewport(trimmed);
    }

    None
}

fn split_cmd_and_arg(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let cmd = &input[..idx];
    let rest = &input[idx + ch.len_utf8()..];
    if cmd.is_empty() || rest.is_empty() || rest.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    Some((cmd, rest))
}
