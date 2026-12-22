# Tenant import probation classification

The CLI reads an operator-reviewed JSON options file using `--options PATH`. When a preview would create or recreate employees, specify one of these fields in that options object:

```json
{ "probation_import_mode": "HISTORICAL" }
```

Historical rows are created with unknown probation classification for explicit legacy review; importing a row does not invent a confirmation or waive probation. Use this mode only for reviewed historical records.

```json
{ "probation_import_mode": "NEW_HIRE", "new_hire_code_override_reason": "Reviewed migration of assigned employee codes" }
```

New hires are evaluated using the tenant's effective configured probation policy. Their supplied employee codes are preserved for import matching and treated as audited overrides: the current importer needs `employee:code_override` with `ALL` scope, and the run needs a nonblank override reason of at most 1000 characters. Preview checks these requirements; apply checks current authority again and records allocation and audit in the creation transaction. When policy matches employment types, each employee requires an `employment_type` string in the package's employee object. Missing or blank values cannot be treated as an exemption. The selected mode applies to the whole import run; split mixed historical and new-hire records into separately reviewed packages. Mode and override reason can be omitted when the preview creates no employee rows. These snippets show the additional options only; retain all other fields required by the target's existing options contract.

The normal validate, preview and apply workflow still applies. Preview and apply recheck the reviewed target and operator authority; no migration or deployment is performed by the CLI.
