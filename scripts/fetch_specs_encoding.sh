#!/usr/bin/env bash
# Fetch official in-force ITU-T ASN.1 Encoding Rules specifications (English PDFs)
# into gitignored .specs/encoding/ and extract searchable text via pdftotext.
#
# Specifications downloaded (02/2021 in-force editions):
#   - ITU-T X.691 (02/2021): Packed Encoding Rules (PER: APER & UPER)
#   - ITU-T X.692 (02/2021): Encoding Control Notation (ECN)
#   - ITU-T X.693 (02/2021): XML Encoding Rules (XER)
#   - ITU-T X.697 (02/2021): JSON Encoding Rules (JER) [reference for VASN-JSON v1]
#
# Usage:
#   ./scripts/fetch_specs_encoding.sh [--force]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_DIR="${REPO_ROOT}/.specs/encoding"
FORCE=0

if [[ "${1:-}" == "--force" ]]; then
    FORCE=1
fi

mkdir -p "${OUT_DIR}"

for tool in curl file pdfinfo pdftotext; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "ERROR: Required tool '${tool}' not found on PATH." >&2
        exit 1
    fi
done

# Format: "<basename>|<ITU-T item id>|<description>"
SPECS=(
    "T-REC-X.691-202102-I|T-REC-X.691-202102-I!!PDF-E|ITU-T X.691 (02/2021) Packed Encoding Rules (PER)"
    "T-REC-X.692-202102-I|T-REC-X.692-202102-I!!PDF-E|ITU-T X.692 (02/2021) Encoding Control Notation (ECN)"
    "T-REC-X.693-202102-I|T-REC-X.693-202102-I!!PDF-E|ITU-T X.693 (02/2021) XML Encoding Rules (XER)"
    "T-REC-X.697-202102-I|T-REC-X.697-202102-I!!PDF-E|ITU-T X.697 (02/2021) JSON Encoding Rules (JER)"
)

verify_pdf() {
    local pdf_path="$1"
    if [[ ! -s "${pdf_path}" ]]; then
        return 1
    fi
    if ! head -c 5 "${pdf_path}" | grep -q "^%PDF-"; then
        return 1
    fi
    if ! file -b "${pdf_path}" | grep -qi "PDF document"; then
        return 1
    fi
    if ! pdfinfo "${pdf_path}" >/dev/null 2>&1; then
        return 1
    fi
    return 0
}

for entry in "${SPECS[@]}"; do
    IFS='|' read -r base item_id desc <<< "${entry}"
    pdf_path="${OUT_DIR}/${base}.pdf"
    txt_path="${OUT_DIR}/${base}.txt"
    url="https://www.itu.int/rec/dologin_pub.asp?lang=e&id=${item_id}&type=items"

    if [[ "${FORCE}" -eq 0 ]] && verify_pdf "${pdf_path}"; then
        echo "[SKIP] ${desc} already downloaded and verified: ${pdf_path}"
    else
        echo "[GET ] ${desc}"
        tmp_path="${pdf_path}.tmp"
        curl -fSL --retry 3 --retry-delay 2 \
            -A "Mozilla/5.0 (X11; Linux x86_64) vasn-spec-fetcher/1.0" \
            -o "${tmp_path}" \
            "${url}"
        if ! verify_pdf "${tmp_path}"; then
            echo "ERROR: Downloaded file is not a valid PDF: ${tmp_path}" >&2
            file "${tmp_path}" >&2 || true
            rm -f "${tmp_path}"
            exit 1
        fi
        mv "${tmp_path}" "${pdf_path}"
    fi

    if [[ "${FORCE}" -eq 1 ]] || [[ ! -s "${txt_path}" ]]; then
        echo "[TXT ] Extracting text -> ${txt_path}"
        pdftotext "${pdf_path}" "${txt_path}"
    fi

    pages="$(pdfinfo "${pdf_path}" | awk -F: '/^Pages:/ {gsub(/^[ \t]+/, "", $2); print $2}')"
    size_bytes="$(stat -c%s "${pdf_path}")"
    echo "[ OK ] ${base}.pdf | ${pages} pages | ${size_bytes} bytes | txt=$(wc -l < "${txt_path}") lines"
done

echo "All encoding specifications downloaded and extracted into ${OUT_DIR}."
