#!/usr/bin/env bash
# Community M-of-N Quorum Bridge Manifest Helper (wraps ada-core binaries)
#
# Subcommands:
#   keygen <count_N> <out_dir>
#       Generate N independent Ed25519 operator seeds + public key anchors.
#   sign <payload.json> <output_signed.json> <threshold_M> <seed_file1,seed_file2,...> [anchors_file]
#       Sign payload with M-of-N threshold (enforcing strict production lint) and verify.
#   verify <signed_manifest.json> <anchors_file_or_csv>
#       Verify a signed manifest against trusted operator anchors.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
MANIFEST_PATH="${REPO_ROOT}/ada-core/Cargo.toml"

run_bin() {
  local bin_name="$1"
  shift
  cargo run --quiet --manifest-path "${MANIFEST_PATH}" \
    --no-default-features --features proto,bundled-sqlite \
    --bin "${bin_name}" -- "$@"
}

cmd="${1:-help}"
shift || true

case "${cmd}" in
  keygen)
    COUNT="${1:?usage: quorum-manifest.sh keygen <count_N> <out_dir>}"
    OUT_DIR="${2:?usage: quorum-manifest.sh keygen <count_N> <out_dir>}"
    mkdir -p "${OUT_DIR}"
    chmod 700 "${OUT_DIR}"
    ANCHORS_FILE="${OUT_DIR}/anchors.txt"
    : > "${ANCHORS_FILE}"

    for i in $(seq 1 "${COUNT}"); do
      SEED_FILE="${OUT_DIR}/operator-${i}.seed.hex"
      PUB_FILE="${OUT_DIR}/operator-${i}.pub.hex"
      if [[ -f "${SEED_FILE}" ]]; then
        echo "Refusing to overwrite existing key: ${SEED_FILE}" >&2
        exit 1
      fi
      SEED="$(openssl rand -hex 32)"
      printf '%s\n' "${SEED}" > "${SEED_FILE}"
      chmod 600 "${SEED_FILE}"
      PUB="$(ADA_BRIDGE_SIGNING_SEED="${SEED}" run_bin derive_manifest_public_key)"
      printf '%s\n' "${PUB}" > "${PUB_FILE}"
      printf '%s\n' "${PUB}" >> "${ANCHORS_FILE}"
      echo "Operator #${i} public key: ${PUB}  (seed: ${SEED_FILE})"
    done

    echo ""
    echo "Wrote ${COUNT} operator keys. Distribute each *.seed.hex to a DIFFERENT operator."
    echo "Public trust anchors saved to: ${ANCHORS_FILE}"
    ;;

  sign)
    PAYLOAD="${1:?usage: quorum-manifest.sh sign <payload.json> <out.json> <M> <seed1,seed2,...> [anchors_file]}"
    OUTPUT="${2:?missing output path}"
    THRESHOLD="${3:?missing threshold M}"
    SEED_FILES_CSV="${4:?missing comma-separated seed file paths}"
    ANCHORS_FILE="${5:-}"

    IFS=',' read -r -a SEED_FILES <<< "${SEED_FILES_CSV}"
    SEEDS_JOINED=""
    for sf in "${SEED_FILES[@]}"; do
      s="$(tr -d ' \r\n' < "${sf}")"
      if [[ -n "${SEEDS_JOINED}" ]]; then
        SEEDS_JOINED="${SEEDS_JOINED},${s}"
      else
        SEEDS_JOINED="${s}"
      fi
    done

    ADA_BRIDGE_SIGNING_SEEDS="${SEEDS_JOINED}" \
    ADA_BRIDGE_THRESHOLD="${THRESHOLD}" \
      run_bin sign_manifest "${PAYLOAD}" "${OUTPUT}"

    if [[ -n "${ANCHORS_FILE}" ]]; then
      ANCHORS_CSV="$(paste -sd ',' "${ANCHORS_FILE}")"
      run_bin verify_manifest "${OUTPUT}" "${ANCHORS_CSV}"
    fi
    ;;

  verify)
    SIGNED="${1:?usage: quorum-manifest.sh verify <signed.json> <anchors_file_or_csv>}"
    ANCHORS_ARG="${2:?missing anchors file or comma-separated hex keys}"
    if [[ -f "${ANCHORS_ARG}" ]]; then
      ANCHORS_CSV="$(paste -sd ',' "${ANCHORS_ARG}")"
    else
      ANCHORS_CSV="${ANCHORS_ARG}"
    fi
    run_bin verify_manifest "${SIGNED}" "${ANCHORS_CSV}"
    ;;

  *)
    sed -n '1,12p' "$0"
    exit 0
    ;;
esac
