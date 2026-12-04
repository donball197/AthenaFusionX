import re, sys, collections
ansi = re.compile(r"\x1b\[[0-9;]*m")
for path in sys.argv[1:]:
    c = collections.Counter()
    reasons = collections.Counter()
    for raw in open(path, errors="replace"):
        line = ansi.sub("", raw)
        if "[STRATEGIST PROPOSAL]:" in line:
            c["proposals"] += 1
            body = line.split("[STRATEGIST PROPOSAL]:", 1)[1].strip()
            if body and body[0] not in "[{":
                c["prose_before_json"] += 1
            if any(t in body for t in ("<|end|>", "<|start|>", "to=execute_command", "<rfl:")):
                c["control_token_leak"] += 1
        if "extract_actions rejected proposal" in line:
            c["parse_rejected"] += 1
            reasons[line.split("proposal:", 1)[-1].strip()[:90]] += 1
        if "Could not extract valid action" in line:
            c["no_valid_action"] += 1
        if "[PARSE_FAULT]" in line:
            c["parse_fault_marker"] += 1
        if "STRATEGY VIOLATION" in line:
            c["strategy_violation"] += 1
        if "[CODER PATH]" in line:
            c["coder_path_fired"] += 1
        if "WRITE_TRUNCATION" in line:
            c["write_truncation"] += 1
        if "STRATEGIST FAULT" in line:
            c["provider_error"] += 1
    print("==", path)
    for k, v in sorted(c.items()):
        print(f"  {k:20} {v}")
    for r, n in reasons.most_common(5):
        print(f"  reason x{n}: {r}")
