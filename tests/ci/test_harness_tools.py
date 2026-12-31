"""Tests for the harness tools, each with the break it must catch."""

import datetime
import pathlib
import subprocess
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent.parent
TOOLS = REPO / "harness" / "tools"


def tool(name, *args):
    return subprocess.run(
        [sys.executable, str(TOOLS / name), *map(str, args)], capture_output=True, text=True
    )


def fake_goose(tmp_path, source):
    crate = tmp_path / "goose" / "crates" / "goose" / "src"
    crate.mkdir(parents=True)
    (crate / "lib.rs").write_text(source)
    return tmp_path / "goose"


def test_env_names_pass_against_goose_tokens(tmp_path):
    goose = fake_goose(tmp_path, 'env::var("GOOSE_MAX_TURNS"); let x = "GOOSE_MODE";')
    names = tmp_path / "names.txt"
    names.write_text("GOOSE_MAX_TURNS goose turns\nGOOSE_MODE goose mode\nPATH external OS\n")
    result = tool("check_env_names.py", "--names", names, "--goose", goose)
    assert result.returncode == 0, result.stdout
    assert "PASS CI-06" in result.stdout


def test_break_misspelled_goose_name_fails(tmp_path):
    goose = fake_goose(tmp_path, 'env::var("GOOSE_MAX_TURNS");')
    names = tmp_path / "names.txt"
    names.write_text("GOOSE_MAX_TURN goose misspelled\n")
    builder = tmp_path / "env.rs"
    builder.write_text('cmd.env("GOOSE_MAX_TURN", "200");')
    result = tool("check_env_names.py", "--names", names, "--goose", goose, "--builder", builder)
    assert result.returncode == 1
    assert "GOOSE_MAX_TURN is marked goose" in result.stdout


def test_break_builder_sets_unlisted_name(tmp_path):
    goose = fake_goose(tmp_path, '"GOOSE_MODE"')
    names = tmp_path / "names.txt"
    names.write_text("GOOSE_MODE goose mode\n")
    builder = tmp_path / "env.rs"
    builder.write_text('cmd.env("GOOSE_MODE", "approve");\ncmd.env("OPENAI_API_KEY", key);')
    result = tool("check_env_names.py", "--names", names, "--goose", goose, "--builder", builder)
    assert result.returncode == 1
    assert "OPENAI_API_KEY is set by" in result.stdout


def test_repository_env_names_file_is_well_formed(tmp_path):
    goose = fake_goose(tmp_path, "")
    result = tool("check_env_names.py", "--names", REPO / "harness" / "env-names.txt", "--goose", goose)
    # The fake tree has no tokens, so only the token check may fail.
    assert all("is marked goose" in line for line in result.stdout.splitlines() if "FAIL" in line)


def test_verify_strings_break_injected_string(tmp_path):
    binary = tmp_path / "fake-agent"
    binary.write_bytes(b"\x7fELF....fetching https://models.dev/api.json ....")
    strings = REPO / "harness" / "verify-strings.txt"
    sys.path.insert(0, str(TOOLS))
    import verify_binary

    needles = verify_binary.load_strings(str(strings))
    assert "models.dev/api.json" in needles
    assert verify_binary.check_strings(binary.read_bytes(), needles) == ["models.dev/api.json"]
    assert verify_binary.check_strings(b"clean binary", needles) == []


def test_patch_tests_only_keeps_marked_hunks(tmp_path):
    patch = tmp_path / "0099-x.patch"
    patch.write_text(
        "Texas Inference patch 0099 (x): demo\n"
        "From 0 Mon Sep 17 00:00:00 2001\nSubject: [PATCH] demo\n---\n"
        "diff --git a/a.rs b/a.rs\nindex 1..2 100644\n--- a/a.rs\n+++ b/a.rs\n"
        "@@ -1,3 +1,4 @@\n fn a() {}\n+fn code_change() {}\n fn b() {}\n fn c() {}\n"
        "@@ -20,3 +21,5 @@ mod tests {\n     fn t() {}\n+    // ti-patch-test 0099\n+    fn ti_patch_0099() {}\n }\n"
        "diff --git a/b.rs b/b.rs\nindex 1..2 100644\n--- a/b.rs\n+++ b/b.rs\n"
        "@@ -1,2 +1,3 @@\n x\n+y\n z\n-- \n2.43.0\n"
    )
    out = tmp_path / "tests.patch"
    result = tool("patch_tests_only.py", "0099", patch, out)
    assert result.returncode == 0, result.stderr
    text = out.read_text()
    assert "ti_patch_0099" in text
    assert "code_change" not in text
    assert "b.rs" not in text
    assert tool("patch_tests_only.py", "0042", patch, out).returncode == 1


def test_patch_list_matches_goose_lock_and_each_patch_has_a_test_hunk(tmp_path):
    import tomllib

    lock = tomllib.loads((REPO / "harness" / "goose.lock").read_text())
    on_disk = sorted(p.name for p in (REPO / "harness" / "patches").iterdir())
    assert on_disk == sorted(lock["patches"])
    assert [name[:4] for name in lock["patches"]] == [f"{n:04d}" for n in range(0, 12)]
    assert lock["never_skip"] == ["0000"]
    for name in lock["patches"]:
        patch = REPO / "harness" / "patches" / name
        number = name[:4]
        assert patch.read_text().startswith(f"Texas Inference patch {number} (")
        if number in lock["never_skip"]:
            continue
        result = tool("patch_tests_only.py", number, patch, tmp_path / "t.patch")
        assert result.returncode == 0, name


def test_lock_reader_emits_the_patch_list():
    lock = REPO / "harness" / "goose.lock"
    text = lock.read_text()
    assert '"0011-bootstrap-token.patch",' in text
    result = tool("lock.py", lock, "sh")
    listed = [line for line in result.stdout.splitlines() if line.startswith("LOCK_PATCHES=")][0]
    assert "0000-ti-approval.patch" in listed and "0011-bootstrap-token.patch" in listed


def write_accepted(tmp_path, expires):
    accepted = tmp_path / "accepted.toml"
    accepted.write_text(
        f'[[accepted]]\nid = "RUSTSEC-2099-0001"\nreason = "not reachable"\nexpires = "{expires}"\n'
    )
    return accepted


def test_deny_config_applies_unexpired_acceptance(tmp_path):
    future = datetime.date.today() + datetime.timedelta(days=30)
    out = tmp_path / "deny.toml"
    result = tool("deny_config.py", REPO / "deny.toml", write_accepted(tmp_path, future), out)
    assert result.returncode == 0, result.stderr
    assert "RUSTSEC-2099-0001" in out.read_text()


def test_break_expired_acceptance_is_dropped(tmp_path):
    past = datetime.date.today() - datetime.timedelta(days=1)
    out = tmp_path / "deny.toml"
    result = tool("deny_config.py", REPO / "deny.toml", write_accepted(tmp_path, past), out)
    assert result.returncode == 0
    assert "expired" in result.stdout
    assert "RUSTSEC-2099-0001" not in out.read_text()


def test_lock_reader_emits_pinned_values():
    result = tool("lock.py", REPO / "harness" / "goose.lock", "sh")
    assert result.returncode == 0, result.stderr
    assert "LOCK_COMMIT='c546eaa1cd02696e4cd628e203df51429e158175'" in result.stdout
    assert "LOCK_PROFILE='lean'" in result.stdout
    assert "PANIC=unwind" in result.stdout
