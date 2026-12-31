#!/usr/bin/env python3
"""Step 7 UI breaks (spec 12, "for UI tests a Vitest flag"): each entry
replaces one line, runs its Vitest file, expects it to fail, and restores
the file. Prints PASS or FAIL per break. Usage: run_ui_breaks.py [id ...]
"""
import subprocess, sys
ROOT=str(__import__("pathlib").Path(__file__).resolve().parents[2])
B=[
("first-run-project-before-key","ui/src/components/FirstRun.tsx",'disabled={!keySaved || projectBusy}','disabled={projectBusy}',"tests/FirstRun.test.tsx"),
("settings-import-skips-picker","ui/src/core/tauriClient.ts",'importSkill: () => strict<ImportedSkill | null>("import_skill"),','importSkill: async () => null,','tests/tauriClient.test.ts'),
("diagnostics-without-dialog","ui/src/components/SettingsModal.tsx",'.then((path) => path && setSaved(path))','.then(() => setSaved(null))','tests/Settings.test.tsx'),
("banners-ignore-rate-limit","ui/src/stores/banners.ts",'if (code === "api_key_rejected" || code === "rate_limited" || code === "context_exceeded")','if (code === "api_key_rejected" || code === "context_exceeded")','tests/Banners.test.tsx'),
("egress-drops-once","ui/src/components/EgressPrompt.tsx",'<Choice armed={armed} label="Allow once" onClick={() => onAnswer("once")} />','','tests/EgressPrompt.test.tsx'),
("egress-no-cd-prefix","ui/src/components/EgressPrompt.tsx",'{cdPrefix(cwd)}','','tests/EgressPrompt.test.tsx'),
("processes-wrong-pid","ui/src/components/RunningProcesses.tsx",'onStop(p.pid);','onStop(processes[0]?.pid ?? 0);','tests/RunningProcesses.test.tsx'),
("restore-forgets-panel","ui/src/stores/restore.ts",'panelOpen: value.panelOpen !== false,','panelOpen: true,','tests/Restore.test.tsx'),
("skill-name-unvalidated","ui/src/lib/fuzzy.ts",'return validSkillName(name) ? `Use the \\`${name}\\` skill.` : null;','return `Use the \\`${name}\\` skill.`;','tests/SkillMenu.test.tsx'),
("skill-menu-raw-name","ui/src/components/Composer.tsx",'if (s) pick(skillInsert(s.name));','if (s) pick(s.name);','tests/SkillMenu.test.tsx'),
("file-mention-absolute","ui/src/components/Composer.tsx",'if (f) pick(f);','if (f) pick(`/Users/you/${f}`);','tests/SkillMenu.test.tsx'),
("diff-shows-hidden","ui/src/components/DiffView.tsx",'{showHidden(line.text)}','{line.text}','tests/Round3.test.tsx'),
("diff-drops-deleted","ui/src/components/CodeView.tsx",'original: before,','original: after,','tests/CodeView.test.tsx'),
("list-not-virtual","ui/src/components/MessageList.tsx",'const virtual = rows.length > VIRTUAL_THRESHOLD;','const virtual = false;','tests/VirtualList.test.tsx'),
("rule-without-draft","ui/src/components/desk/DeskTabs.tsx",'      setDraft(await client.draftRule(lessonId));','      setDraft({ lessonId, file: "x", old: "", new: "" });','tests/Round3.test.tsx'),
("settings-windows-everywhere","ui/src/components/SettingsModal.tsx",'{os === "windows" && (','{(', 'tests/Settings.test.tsx'),
("desk-no-report-ready","ui/src/core/dispatch.ts",'useReports.getState().upsert(event.report);','','tests/DeskReal.test.tsx'),
]
only=sys.argv[1:]
ok=0
for bid,f,old,new,test in B:
    if only and bid not in only: continue
    p=f"{ROOT}/{f}"; s=open(p).read()
    if old not in s: print("MISSING",bid); continue
    open(p,'w').write(s.replace(old,new,1))
    r=subprocess.run(["npx","vitest","run",test.replace("tests/","tests/")],cwd=f"{ROOT}/ui",capture_output=True,text=True)
    open(p,'w').write(s)
    failed = r.returncode!=0 and "failed" in r.stdout
    print(("PASS" if failed else "FAIL"), bid, "->", test)
    ok+=failed
total = len([b for b in B if not only or b[0] in only])
print(f"{'PASS' if ok == total else 'FAIL'}: {ok} of {total} UI breaks behave")
sys.exit(0 if ok == total else 1)
