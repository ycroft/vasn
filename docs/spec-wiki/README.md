# `vasn` ITU-T ASN.1 Specification LLM Wiki (`docs/spec-wiki/`)

> **Authoritative Clause-Indexed Quick Reference** distilled directly from official **ITU-T 02/2021** recommendations.
> Raw ITU-T PDFs are copyrighted and **never** committed to Git; fetch them locally into `.specs/` with:
> ```bash
> ./scripts/fetch_specs.sh
> ```

---

## 1. Document Map

| Domain | Wiki File | ITU-T Source (02/2021) | Primary Consumers |
| :--- | :--- | :--- | :--- |
| **Syntax & Core Types** | [x680-syntax.md](x680-syntax.md) | X.680 (196 pp) | `vasn-peg`, `vasn-compiler`, `vasn-tracer` |
| **Information Object Classes** | [x681-ioc.md](x681-ioc.md) | X.681 (42 pp) | `vasn-compiler` (2-phase `WITH SYNTAX`, S1AP IOC) |
| **Constraints & Table Relations** | [x682-constraints.md](x682-constraints.md) | X.682 (20 pp) | `vasn-compiler` (`@` / `@.` scoping, `CONTAINING`) |
| **Parameterization** | [x683-parameterization.md](x683-parameterization.md) | X.683 (22 pp) | `vasn-compiler` (S1AP `ProtocolIE-Container` monomorphization) |
| **PER Common Rules** | [x691-per-common.md](x691-per-common.md) | X.691 (72 pp) | `vasn-ir`, `vasn-codec-aper`, `vasn-codec-uper`, `vasn-tracer` |
| **APER (Aligned PER)** | [x691-aper.md](x691-aper.md) | X.691 (72 pp) | `vasn-codec-aper`, APER backend, S1AP |
| **UPER (Unaligned PER)** | [x691-uper.md](x691-uper.md) | X.691 (72 pp) | `vasn-codec-uper`, UPER backend, LTE/NR RRC |
| **ECN Scope Note** | [x692-ecn.md](x692-ecn.md) | X.692 (206 pp) | `vasn-compiler` (explicit out-of-scope boundary) |
| **XER (XML)** | [x693-xer.md](x693-xer.md) | X.693 (84 pp) | `vasn-tracer` XML serializer/deserializer |
| **`VASN-JSON v1`** | [../vasn-json-spec.md](../vasn-json-spec.md) | X.697 (40 pp) + `vasn` lossless rules | `vasn-tracer`, `vasn-desktop` |

---

## 2. Fast Topic-to-Clause Lookup

- **Lexical tokens, reserved words (91), comments `--` / `/* */`**: [x680-syntax.md](x680-syntax.md) (`X.680 §11–§12`)
- **Automatic tagging & canonical tag sorting (`SET`/`CHOICE`)**: [x680-syntax.md](x680-syntax.md) (`X.680 §8.6, §25.8, §31.2.7`), [x691-per-common.md](x691-per-common.md) (`X.691 §10.2`)
- **Extension markers `...`, double-ellipsis, `[[ ... ]]` version groups**: [x680-syntax.md](x680-syntax.md) (`X.680 §25`), [x691-per-common.md](x691-per-common.md) (`X.691 §19.9`)
- **`CLASS ... WITH SYNTAX` & S1AP `S1AP-PROTOCOL-IES` / `S1AP-ELEMENTARY-PROCEDURE`**: [x681-ioc.md](x681-ioc.md) (`X.681 §9–§14`)
- **Component Relation Constraints (`{Set}{@field}` vs `{@..field}`) & `CONTAINING`**: [x682-constraints.md](x682-constraints.md) (`X.682 §10–§11`)
- **S1AP `ProtocolIE-Container` parameterization & tagging hygiene**: [x683-parameterization.md](x683-parameterization.md) (`X.683 §8–§10`)
- **PER-visible constraints & extensibility propagation**: [x691-per-common.md](x691-per-common.md) (`X.691 §10.3`)
- **Length determinants, 16K/32K/48K/64K fragmentation & `0x00` terminator**: [x691-per-common.md](x691-per-common.md) (`X.691 §11.9`)
- **APER 4-regime constrained integer (`1`, `2..255`, `256`, `257..65536`, `>65536`) & alignment traps**: [x691-aper.md](x691-aper.md) (`X.691 §11.5.7, §11.9.3, §16, §17, §30`)
- **UPER zero-alignment bit packing, `BIT STRING (CONTAINING T)` no-octet-pad & empty PDU `0x00`**: [x691-uper.md](x691-uper.md) (`X.691 §11.1.3.1–§11.1.3.2, §11.5.6, §11.9.4`)
- **Open Type outer length wrapper & 1-octet minimum**: [x691-per-common.md](x691-per-common.md) (`X.691 §11.1–§11.2`), [x691-aper.md](x691-aper.md)
