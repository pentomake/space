set -euo pipefail
cd "$(dirname "$0")/../.."

skip=" codex_availability windows_native managed_install muse_account_live pi_live real_acp_lifecycle real_quiet_survey coordinator "
tests=()
for f in crates/harness/tests/*.rs crates/preview/tests/*.rs crates/doc/tests/*.rs; do
  name="$(basename "$f" .rs)"
  [[ "$skip" == *" $name "* ]] || tests+=(--test "$name")
done

for t in misc geometry born_doc_race restart_resume side_chats message_queue voice_runtime; do
  tests+=(--test "$t")
done

exec cargo nextest run --config-file scripts/ci/nextest.toml --locked --no-fail-fast \
  -p space-harness -p space-engine -p space-sync -p space-update -p space-doc -p space-preview \
  -p space-mcp -p space-proto -p space-rpc -p space-orb -p space-voice-session -p space-voice-media \
  --features space-harness/native-fixture \
  --lib --bins "${tests[@]}" \
  -E 'not ((package(space-proto) & not test(voice)) | (package(space-rpc) & kind(lib)))' "$@"
