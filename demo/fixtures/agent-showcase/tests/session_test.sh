#!/bin/sh
# The demo validator checks this file is part of the agent's atomic proposal.
grep -q 'REQ-AUTH-001' ../src/auth/session.rs
