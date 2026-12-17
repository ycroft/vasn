#!/usr/bin/env bash
# Fetch official in-force ITU-T ASN.1 syntax & semantics specifications
# (X.680, X.681, X.682, X.683 — February 2021 editions) into .specs/syntax/
# and extract searchable plain text via pdftotext.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_DIR="${REPO_ROOT}/.specs/syntax"

for cmd in curl file pdfinfo pdftotext; do
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        echo "ERROR: required command '${cmd}' not found in PATH" >&2
        exit 1
    fi
done

mkdir -p "${OUT_DIR}"

# Format: "<short_name>|<itu_doc_id>"
SPECS=(
    "T-REC-X.680-202102-I|T-REC-X.680-202102-I!!PDF-E"
    "T-REC-X.681-202102-I|T-REC-X.681-202102-I!!PDF-E"
    "T-REC-X.682-202102-I|T-REC-X.682-202102-I!!PDF-E"
    "T-REC-X.683-202102-I|T-REC-X.683-202102-I!!PDF-E"
)

for entry in "${SPECS[@]}"; do
    IFS='|' read -r name doc_id <<< "${entry}"
    pdf_path="${OUT_DIR}/${name}.pdf"
    txt_path="${OUT_DIR}/${name}.txt"
    url="https://www.itu.int/rec/dologin_pub.asp?lang=e&id=${doc_id}&type=items"

    if [[ -s "${pdf_path}" ]] && pdfinfo "${pdf_path}" >/dev/null 2>&1; then
        echo "[skip] ${pdf_path} already exists and is a valid PDF"
    else
        echo "[fetch] ${name} from ${url}"
        tmp_pdf="${pdf_path}.tmp"
        curl -fSL --retry 3 --retry-delay 2 -A "vasn-spec-librarian/1.0" \
            -o "${tmp_pdf}" "${url}"

        if ! file -b "${tmp_pdf}" | grep -qi "PDF document"; then
            echo "ERROR: Downloaded file for ${name} is not a valid PDF ($(file -b "${tmp_pdf}"))" >&2
            rm -f "${tmp_pdf}"
            exit 1
        fi
        if ! pdfinfo "${tmp_pdf}" >/dev/null 2>&1; then
            echo "ERROR: pdfinfo validation failed for ${name}" >&2
            rm -f "${tmp_pdf}"
            exit 1
        fi
        mv "${tmp_pdf}" "${pdf_path}"
    fi

    pages="$(pdfinfo "${pdf_path}" | awk -F: '/^Pages:/ {gsub(/^[ \t]+/, "", $2); print $2}')"
    size="$(stat -c%s "${pdf_path}")"
    echo "[ok]   ${pdf_path} (${pages} pages, ${size} bytes)"

    if [[ ! -s "${txt_path}" ]] || [[ "${pdf_path}" -nt "${txt_path}" ]]; then
        echo "[text] extracting ${txt_path}"
        pdftotext "${pdf_path}" "${txt_path}"
    fi
done

echo "Done. All X.680-X.683 specifications verified in ${OUT_DIR}."
