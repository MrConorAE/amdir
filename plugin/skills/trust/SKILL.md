---
name: trust
description: Set this session's trust level. Only the user can run this.
argument-hint: <level>
disable-model-invocation: true
allowed-tools: Bash(amdir policy:*)
---
!`amdir policy $ARGUMENTS`

Acknowledge this in one short line. Don't start, resume or retry anything because of this change; wait for the user's next message.
