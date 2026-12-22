"""Restricted regression for the exact authoritative FNF payout read statement."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

source = Path(sys.argv[1]).resolve(strict=True)
record = json.loads(source.read_text(encoding='utf-8'))
assert source.name == 'financial-service.json' and record['kind'] == 'owned-financial-command-fixture-v1'
fixture = ControlsFixture(record['sourceManifest'], 'payroll')
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
assert source.parent == Path(record['directory']).resolve(strict=True)
assert source.parent.parent == Path(manifest['root']).resolve(strict=True)
assert record['database'] == manifest['databases']['payroll']
schema, role, tenant = record['schema'], record['runtimeRole'], str(uuid.UUID(record['tenant']))
assert uuid.UUID(tenant).int and re.fullmatch(r'financial_chain_[0-9]{10,25}', schema)
assert role == 'financial_native_' + source.parent.name.removeprefix('financial-fullchain-')[:16]
assert re.fullmatch(r'financial_native_[a-f0-9]{16}', role)
assert fixture.migration_receipt_digest(schema) == record['migrationReceiptSha256']
grants = (source.parent / 'financial-runtime-grants.sql').read_text(encoding='utf-8')
assert hashlib.sha256(grants.encode()).hexdigest() == record['runtimeContractSha256']
assert fixture.success(f"SELECT NOT has_any_column_privilege('{role}','{schema}.fnf_payout_source','UPDATE')") == 't'
text = (fixture.workspace / 'hrms-svc/crates/kabipay-payroll/src/fnf/statement_finalize.rs').read_text(encoding='utf-8')
pattern = r'"(SELECT source_kind,source_id,amount,already_paid,withholding,other_recovery,eligible_for_loan,approval_reference,liability_id,source_version,selected_minor FROM fnf_payout_source WHERE tenant_id=\$1 AND fnf_id=\$2 ORDER BY source_kind,source_id(?: FOR UPDATE)?)"'
matches = re.findall(pattern, text)
assert len(matches) == 1
current = matches[0].replace('$1', "'" + tenant + "'::uuid").replace('$2', "'00000000-0000-0000-0000-000000000001'::uuid")
prefix = f'BEGIN;SET LOCAL search_path="{schema}",public;SET LOCAL ROLE "{role}";'
legacy = current.removesuffix(' FOR UPDATE') + ' FOR UPDATE'
denied = fixture.execute(prefix + legacy + ';ROLLBACK;')
assert denied.returncode != 0 and 'permission denied for table fnf_payout_source' in denied.stderr
read = fixture.execute(prefix + current + ';ROLLBACK;')
assert read.returncode == 0, read.stderr
print('Restricted legacy row-lock RED; authoritative read GREEN; payout UPDATE remains denied')
