---
created_at: 2027-01-02T00:00:00Z
updated_at: 2027-01-02T08:28:21Z
---

# List resolved settings

## Why

Inspecting settings currently requires knowing each key in advance.

## What Changes

Add `smith config show` and accept `config explain` without a key to list
winning values and sources using the existing secret-safe display.

## Impact

CLI inspection and documentation only; no configuration or persistence changes.
