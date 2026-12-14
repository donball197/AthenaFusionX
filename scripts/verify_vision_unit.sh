#!/bin/bash
cd /root/AthenaFusionX/glm-5.3-flash-from-scratch || exit 2
.venv/bin/python -m pytest tests/test_vision_unit.py -q --tb=line -p no:cacheprovider > /tmp/vu.out 2>&1
rc=$?
echo "VERIFY_EXIT=$rc"
grep -E '^FAILED|^ERROR' /tmp/vu.out | cut -c1-160
grep -E '^/.*Error|^E ' /tmp/vu.out | cut -c1-200
tail -1 /tmp/vu.out
exit $rc
