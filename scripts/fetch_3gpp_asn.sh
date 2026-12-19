#!/usr/bin/env bash
# Fetch official 3GPP ASN.1 specifications bundled with Wireshark v4.2.2
# (matching tshark 4.2.2 dissectors 1:1) into local gitignored .specs/3gpp/.
#
# Protocols:
#   - s1ap    (3GPP TS 36.413)
#   - ngap    (3GPP TS 38.413)
#   - xnap    (3GPP TS 38.423)
#   - x2ap    (3GPP TS 36.423)
#   - lte-rrc (3GPP TS 36.331)
#   - nr-rrc  (3GPP TS 38.331)
#
# NEVER commit anything under .specs/3gpp/ to version control.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_ROOT="${REPO_ROOT}/.specs/3gpp"
WIRESHARK_TAG="v4.2.2"

PRIMARY_BASE="https://gitlab.com/wireshark/wireshark/-/raw/${WIRESHARK_TAG}/epan/dissectors/asn1"
FALLBACK_BASE="https://raw.githubusercontent.com/wireshark/wireshark/${WIRESHARK_TAG}/epan/dissectors/asn1"

for cmd in curl grep awk wc; do
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        echo "ERROR: required command '${cmd}' not found in PATH" >&2
        exit 1
    fi
done

# Format: "<protocol_dir>|<filename>"
FILES=(
    # S1AP (3GPP TS 36.413)
    "s1ap|S1AP-CommonDataTypes.asn"
    "s1ap|S1AP-Constants.asn"
    "s1ap|S1AP-Containers.asn"
    "s1ap|S1AP-IEs.asn"
    "s1ap|S1AP-PDU-Contents.asn"
    "s1ap|S1AP-PDU-Descriptions.asn"
    "s1ap|S1AP-SonTransfer-IEs.asn"

    # NGAP (3GPP TS 38.413)
    "ngap|NGAP-CommonDataTypes.asn"
    "ngap|NGAP-Constants.asn"
    "ngap|NGAP-Containers.asn"
    "ngap|NGAP-IEs.asn"
    "ngap|NGAP-PDU-Contents.asn"
    "ngap|NGAP-PDU-Descriptions.asn"

    # XnAP (3GPP TS 38.423)
    "xnap|XnAP-CommonDataTypes.asn"
    "xnap|XnAP-Constants.asn"
    "xnap|XnAP-Containers.asn"
    "xnap|XnAP-IEs.asn"
    "xnap|XnAP-PDU-Contents.asn"
    "xnap|XnAP-PDU-Descriptions.asn"

    # X2AP (3GPP TS 36.423)
    "x2ap|X2AP-CommonDataTypes.asn"
    "x2ap|X2AP-Constants.asn"
    "x2ap|X2AP-Containers.asn"
    "x2ap|X2AP-IEs.asn"
    "x2ap|X2AP-PDU-Contents.asn"
    "x2ap|X2AP-PDU-Descriptions.asn"

    # LTE RRC (3GPP TS 36.331)
    "lte-rrc|EUTRA-RRC-Definitions.asn"
    "lte-rrc|EUTRA-InterNodeDefinitions.asn"
    "lte-rrc|EUTRA-UE-Variables.asn"
    "lte-rrc|EUTRA-Sidelink-Preconf.asn"
    "lte-rrc|NBIOT-RRC-Definitions.asn"
    "lte-rrc|NBIOT-InterNodeDefinitions.asn"
    "lte-rrc|NBIOT-UE-Variables.asn"
    "lte-rrc|PC5-RRC-Definitions.asn"

    # NR RRC (3GPP TS 38.331)
    "nr-rrc|NR-RRC-Definitions.asn"
    "nr-rrc|NR-InterNodeDefinitions.asn"
    "nr-rrc|NR-UE-Variables.asn"
    "nr-rrc|NR-Sidelink-Preconf.asn"
    "nr-rrc|NR-Sidelink-DiscoveryMessage.asn"
    "nr-rrc|PC5-RRC-Definitions.asn"
)

validate_asn1() {
    local filepath="$1"
    if [[ ! -s "${filepath}" ]]; then
        return 1
    fi
    # Reject HTML error pages (404/403/500)
    if grep -Eiq '^[[:space:]]*(<!DOCTYPE[[:space:]]+html|<html|<head|<title)' "${filepath}"; then
        return 1
    fi
    # Require ASN.1 module markers: DEFINITIONS, BEGIN, and END
    if ! grep -Eq '\bDEFINITIONS\b' "${filepath}"; then
        return 1
    fi
    if ! grep -Eq '\bBEGIN\b' "${filepath}"; then
        return 1
    fi
    if ! grep -Eq '\bEND\b' "${filepath}"; then
        return 1
    fi
    return 0
}

extract_modules() {
    local filepath="$1"
    # Handle both single-line ("Mod DEFINITIONS") and multi-line ("Mod { ... } \n DEFINITIONS") headers
    awk '
        {
            line = $0
            sub(/--.*$/, "", line)
            # Collapse whitespace and tokenize
            n = split(line, toks, /[ \t\r]+/)
            for (i = 1; i <= n; i++) {
                t = toks[i]
                if (t == "") continue
                if (in_oid > 0) {
                    if (index(t, "{") > 0) in_oid++
                    if (index(t, "}") > 0) in_oid--
                    continue
                }
                if (t == "DEFINITIONS") {
                    if (cand != "") {
                        mods = (mods == "" ? cand : mods "," cand)
                        cand = ""
                    }
                    continue
                }
                if (t ~ /^\{/) {
                    if (index(t, "}") == 0) in_oid = 1
                    continue
                }
                if (cand == "" && t ~ /^[A-Z][A-Za-z0-9-]*$/) {
                    cand = t
                } else if (t == "BEGIN" || t == "END" || t == "::=") {
                    cand = ""
                } else if (t ~ /^[A-Z][A-Za-z0-9-]*$/) {
                    cand = t
                }
            }
        }
        END { print mods }
    ' "${filepath}"
}

fetch_file() {
    local proto="$1"
    local fname="$2"
    local dest="$3"
    local tmp="${dest}.tmp"

    local primary_url="${PRIMARY_BASE}/${proto}/${fname}"
    local fallback_url="${FALLBACK_BASE}/${proto}/${fname}"

    if curl -fsSL --retry 3 --retry-delay 2 -A "vasn-3gpp-corpus/1.0" -o "${tmp}" "${primary_url}" \
        && validate_asn1 "${tmp}"; then
        mv "${tmp}" "${dest}"
        return 0
    fi
    rm -f "${tmp}"

    echo "  [WARN] Primary source failed for ${proto}/${fname}, trying GitHub mirror..." >&2
    if curl -fsSL --retry 3 --retry-delay 2 -A "vasn-3gpp-corpus/1.0" -o "${tmp}" "${fallback_url}" \
        && validate_asn1 "${tmp}"; then
        mv "${tmp}" "${dest}"
        return 0
    fi
    rm -f "${tmp}"

    echo "ERROR: Failed to fetch valid ASN.1 for ${proto}/${fname} from both primary and fallback URLs." >&2
    return 1
}

total_files=0
total_lines=0
fetched_count=0
skipped_count=0

for entry in "${FILES[@]}"; do
    IFS='|' read -r proto fname <<< "${entry}"
    proto_dir="${OUT_ROOT}/${proto}"
    dest="${proto_dir}/${fname}"
    mkdir -p "${proto_dir}"

    if validate_asn1 "${dest}"; then
        status="SKIP"
        skipped_count=$((skipped_count + 1))
    else
        fetch_file "${proto}" "${fname}" "${dest}"
        status="FETCH"
        fetched_count=$((fetched_count + 1))
    fi

    lines="$(wc -l < "${dest}" | tr -d ' ')"
    modules="$(extract_modules "${dest}")"
    total_files=$((total_files + 1))
    total_lines=$((total_lines + lines))

    printf "[%-5s] %-42s %7s lines  modules=[%s]\n" \
        "${status}" "${proto}/${fname}" "${lines}" "${modules}"
done

echo "--------------------------------------------------------------------------------"
echo "Done: ${total_files} ASN.1 files verified (${fetched_count} fetched, ${skipped_count} skipped), ${total_lines} total lines in ${OUT_ROOT}"
