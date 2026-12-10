# Audits, Formal Specifications & Test Results

This folder collects the formal cryptographic/wire specification, internal security audits, and reproducible automated test results for ADA Messenger.

> **Independent External Audit Status:** **Not yet conducted (Pending / Ready for Review).**  
> All documents here were authored by the project maintainers as internal engineering reviews and as the **entry package for independent third-party auditors**.

| Document | Description |
| :--- | :--- |
| [CRYPTO_SPEC.md](CRYPTO_SPEC.md) | **Formal Cryptographic & Wire Protocol Specification** (post-Stage 0–6): primitives, exact domain tags, byte layouts, state machines, and threat boundaries for external auditors & compatible third-party clients. |
| [TEST_RESULTS.md](TEST_RESULTS.md) | Reproducible automated test results (`ada-core` 251 tests incl. 60k fuzz mutations, `cf-workers` 33 tests, Android/Desktop JVM, and CI SQLCipher/instrumentation/libFuzzer gates). |
| [FULL_AUDIT_REPORT.md](FULL_AUDIT_REPORT.md) | Full internal security & engineering review of `ada-core`, Android, Desktop, Workers, and CI/CD (Russian). |
| [FORENSIC_AUDIT.md](FORENSIC_AUDIT.md) | Forensic-resistance review of encrypted on-device storage (`SQLCipher`, `ADPV v2` / `ADP3`, Keystore/DPAPI) (Russian). |
| [SECURITY_REVIEW_MAILBOX_MANIFEST.md](SECURITY_REVIEW_MAILBOX_MANIFEST.md) | Internal security review of the bridge mailbox & signed manifest protocol (Russian). |

To reproduce all local test runs, see [TEST_RESULTS.md](TEST_RESULTS.md#4-how-to-reproduce-locally).
