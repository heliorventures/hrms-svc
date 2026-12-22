"""Freeze or apply one reviewed SELECT(version) grant on a guarded owned fixture."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

assert len(sys.argv) in (2, 5), 'use <child receipt> or <child receipt> --apply-frozen <plan> <plan-sha256>'
if len(sys.argv) == 5:
    assert sys.argv[2] == '--apply-frozen'
child_path = Path(sys.argv[1]).resolve(strict=True)
child_bytes = child_path.read_bytes()
child = json.loads(child_bytes.decode('utf-8-sig'))
assert child['kind'] == 'owned-comp-off-authority-v1'
assert child['purpose'] == 'evidence-failure-v1' and child['domain'] == 'leave'
fixture = ControlsFixture(child['sourceManifest'], 'leave')
manifest_path = Path(child['sourceManifest']).resolve(strict=True)
manifest = json.loads(manifest_path.read_text(encoding='utf-8-sig'))
root = Path(manifest['root']).resolve(strict=True)
source_path = Path(child['sourceReceipt']).resolve(strict=True)
assert source_path.name == 'receipt.json' and source_path.parent.parent == root
assert re.fullmatch(r'fullchain-[a-f0-9]{32}', source_path.parent.name)
assert hashlib.sha256(source_path.read_bytes()).hexdigest() == child['sourceReceiptSha256']
source = json.loads(source_path.read_text(encoding='utf-8-sig'))
assert source['kind'] == 'owned-controls-fullchain-v1'
for field in ('sourceManifest', 'domain', 'database', 'schema', 'tenant', 'tenantReceipts', 'migrationReceiptSha256'):
    assert child[field] == source[field]
assert source['tenantReceipts'] in (312, 318)
assert child_path.name == 'receipt.json' and child_path.parent.parent == source_path.parent
run = child['run']
assert re.fullmatch(r'[a-f0-9]{32}', run)
assert child_path.parent.name == 'comp-off-authority-' + run
assert child['directory'] == str(child_path.parent)
schema, tenant, role = child['schema'], child['tenant'], child['runtimeRole']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant and uuid.UUID(tenant).int
assert role == 'compoff_auth_' + run[:16]
assert child['database'] == manifest['databases']['leave']
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(source['tenantReceipts'])
assert fixture.migration_receipt_digest(schema) == source['migrationReceiptSha256']
assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE r.oid IN(m.roleid,m.member)) FROM pg_roles r WHERE rolname='{role}'") == 't'

def negative_privileges():
    return fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user_role','user_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.user_role','role_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.role_permission','role_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.role_permission','permission_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_event','actor_user_id','INSERT') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_event','review_reason','INSERT') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_source','accepted_snapshot','UPDATE') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_source','rejected_snapshot','UPDATE')") == 't'

assert negative_privileges(), 'failure role has forbidden privileges'
assert fixture.success(f"SELECT has_column_privilege('{role}','{schema}.comp_off_auto_source','version','SELECT')") == 'f', 'version read already granted'
sql = f'GRANT SELECT ("version") ON "{schema}"."comp_off_auto_source" TO "{role}";\n'

if len(sys.argv) == 5:
    plan_path = Path(sys.argv[3]).resolve(strict=True)
    plan_hash = sys.argv[4]
    assert re.fullmatch(r'[a-f0-9]{64}', plan_hash)
    assert hashlib.sha256(plan_path.read_bytes()).hexdigest() == plan_hash
    assert plan_path.name == 'plan.json' and plan_path.parent.parent == child_path.parent
    assert re.fullmatch(r'failure-version-grant-[a-f0-9]{32}', plan_path.parent.name)
    plan = json.loads(plan_path.read_text(encoding='utf-8'))
    assert plan['kind'] == 'owned-comp-off-failure-version-grant-v1'
    assert plan['childReceipt'] == str(child_path)
    assert plan['childReceiptSha256'] == hashlib.sha256(child_bytes).hexdigest()
    sql_path = (plan_path.parent / 'grant.sql').resolve(strict=True)
    assert sql_path.parent == plan_path.parent
    sql_bytes = sql_path.read_bytes()
    assert sql_bytes == sql.encode('utf-8')
    assert hashlib.sha256(sql_bytes).hexdigest() == plan['grantSha256']
    receipt_path = plan_path.parent / 'receipt.json'
    assert not receipt_path.exists(), 'grant plan already applied'
    fixture.success(sql)
    assert fixture.success(f"SELECT has_column_privilege('{role}','{schema}.comp_off_auto_source','version','SELECT')") == 't'
    assert negative_privileges(), 'forbidden privilege detected after grant'
    receipt = dict(plan, planSha256=plan_hash, result='APPLIED')
    receipt_path.write_text(json.dumps(receipt, indent=2), encoding='utf-8')
    print('Version grant receipt:', receipt_path)
else:
    directory = child_path.parent / ('failure-version-grant-' + uuid.uuid4().hex)
    directory.mkdir()
    sql_path = directory / 'grant.sql'
    sql_path.write_text(sql, encoding='utf-8', newline='\n')
    plan = {'kind': 'owned-comp-off-failure-version-grant-v1', 'childReceipt': str(child_path),
            'childReceiptSha256': hashlib.sha256(child_bytes).hexdigest(),
            'grantSha256': hashlib.sha256(sql_path.read_bytes()).hexdigest()}
    plan_path = directory / 'plan.json'
    plan_path.write_text(json.dumps(plan, indent=2), encoding='utf-8')
    print('Review exact grant:', sql_path)
    print('Frozen plan:', plan_path)
    print('Frozen plan SHA-256:', hashlib.sha256(plan_path.read_bytes()).hexdigest())
