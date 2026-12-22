"""Prepare only exact receipt-owned synthetic identities and signed-workflow inputs.

Uses real Liquibase-created tables. Payroll business writes are later performed
by the restricted native controller with genuinely verified RS256 client JWTs.
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import uuid
from owned_controls_fixture import ControlsFixture


def read(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))


def ident(value):
    assert re.fullmatch(r'[a-z_][a-z_0-9]{0,62}', value)
    return '"' + value + '"'


def uid(value):
    assert str(uuid.UUID(value)) == value and uuid.UUID(value).int
    return value


source_path, target_path, upgrade_path = [Path(p).resolve(strict=True) for p in sys.argv[1:4]]
source, target, upgrade = map(read, (source_path, target_path, upgrade_path))
manifest_path = Path(source['sourceManifest']).resolve(strict=True)
manifest = read(manifest_path)
root = Path(manifest['root']).resolve(strict=True)
assert source['kind'] == 'owned-organization-payable-fixture-v1' and source['domain'] == 'migration'
assert target['kind'] == 'owned-financial-command-fixture-v1' and target['domain'] == 'payroll'
assert Path(target['sourceManifest']).resolve(strict=True) == manifest_path
assert all(p.parent.parent == root for p in (source_path, target_path, upgrade_path))
assert upgrade_path.parent == source_path.parent
assert source['tenant'] != target['tenant'] and source['database'] != target['database']
for record, domain, prefix, role_prefix, path in (
    (source, 'migration', 'controls_chain_', 'org_payable_native_', source_path),
    (target, 'payroll', 'financial_chain_', 'financial_native_', target_path),
):
    assert record['database'] == manifest['databases'][domain]
    assert re.fullmatch(prefix + r'[0-9]{10,25}', record['schema'])
    uid(record['tenant'])
    suffix = path.parent.name.split('-', 2)[-1]
    # Fullchain and financial-fullchain have different literal directory prefixes.
    suffix = path.parent.name.removeprefix('financial-fullchain-').removeprefix('fullchain-')
    assert re.fullmatch(r'[a-f0-9]{32}', suffix)
    assert record['runtimeRole'] == role_prefix + suffix[:16]

source_db = ControlsFixture(manifest_path, 'migration')
target_db = ControlsFixture(manifest_path, 'payroll')
for db, record in ((source_db, source), (target_db, target)):
    schema = record['schema']
    assert db.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == record['tenant']
    assert db.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='0155-001-organization-payable-actors'") == '1'
    role = record['runtimeRole']
    assert db.success(f"SELECT rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE r.oid IN(m.roleid,m.member)) FROM pg_roles r WHERE rolname='{role}'") == 't'
assert upgrade['schema'] == source['schema'] and upgrade['database'] == source['database']
assert upgrade['migrationReceiptSha256'] == source_db.migration_receipt_digest(source['schema'])
assert target_db.success(f"SELECT count(*) FROM {target['schema']}.databasechangelog") == str(target['tenantReceipts'])
assert source['principal'] == source['local_user'] == target['checker'], 'require the deliberate UUID collision across distinct actor kinds'
principal = uid(source['principal'])
st, tt = uid(source['tenant']), uid(target['tenant'])
ss, ts, role = source['schema'], target['schema'], target['runtimeRole']
for field in ('user', 'employee', 'manager', 'checker'):
    uid(target[field])
assert source_db.success(f"SELECT count(*) FROM {ss}.\"user\" WHERE tenant_id='{st}' AND id='{source['local_user']}' AND is_active AND NOT is_deleted AND NOT must_change_password") == '1'
assert target_db.success(f"SELECT count(*) FROM {ts}.\"user\" WHERE tenant_id='{tt}' AND id IN('{target['user']}','{target['manager']}','{target['checker']}') AND is_active AND NOT is_deleted AND NOT must_change_password") == '3'
assert target_db.success(f"SELECT count(*) FROM {ts}.payroll_cycle") == '0'
assert target_db.success(f"SELECT count(*) FROM kabipay_ops.tenant WHERE id='{st}'") == '0'
assert target_db.success(f"SELECT count(*) FROM kabipay_ops.organization_company WHERE tenant_id IN('{st}','{tt}')") == '0'

ids = {key: str(uuid.uuid4()) for key in ('organization', 'sourceMembership', 'targetMembership', 'binding', 'organizationRole', 'checkerPrincipal', 'sourceLink', 'checkerLink', 'cycle', 'revokedCycle')}
today = target_db.success("SELECT (NOW() AT TIME ZONE 'Asia/Kolkata')::date::text")
year, month = map(int, today.split('-')[:2])
hash_value = hashlib.sha256(json.dumps(ids, sort_keys=True).encode()).hexdigest()
caps = [{'code': code, 'employee_scope': 'ALL'} for code in ('payroll:read', 'payroll:prepare', 'payroll:generate')]
input_value = dict(year=year, month=month, gross_rule='SOURCE_OVERRIDE', fixed_gross='10000', earned_gross_override='10000', lwp_days='0', lwp_divisor='30', lwp_basis='GROSS', lwp_handling='SOURCE_GROSS_INCLUDES_REDUCTION', variable_allowance_ot='0', incentive='0', advance_already_paid='0', additional_deductions=[], statutory_overrides=dict(PF='0', ESI='0', PT='0', TDS='0'), expected_earned_components={'BASIC': '10000'}, expected_employer_contributions={}, expected_statement={}, historical_lwp_included=False, ready=True)

# Exact invoker source/job projections. No wildcard, credential access or mutable
# financial evidence permissions are added by this native-only supplement.
sys.path.insert(0, str(target_db.workspace / 'hrms-database/provisioning/runtime-grants'))
from organization_payroll_columns import ORGANIZATION_PAYROLL_COLUMNS, ORGANIZATION_PAYROLL_SEQUENCES
grants = []
for table, operations in ORGANIZATION_PAYROLL_COLUMNS['hrms_company_payroll'].items():
    for operation, columns in operations.items():
        projection = ','.join(ident(c) for c in columns)
        grants.append(f'GRANT {operation.upper()} ({projection}) ON {ident(ts)}.{ident(table)} TO {ident(role)}')
for sequence in ORGANIZATION_PAYROLL_SEQUENCES['hrms_company_payroll']:
    grants.append(f'GRANT USAGE ON SEQUENCE {ident(ts)}.{ident(sequence)} TO {ident(role)}')
seed = f'''BEGIN;
INSERT INTO kabipay_ops.tenant(id,name,status,country,currency,timezone) VALUES('{st}','Synthetic organization source','ACTIVE','IN','INR','Asia/Kolkata');
INSERT INTO kabipay_ops.tenant_database(id,tenant_id,db_host,db_name,schema_name) VALUES(gen_random_uuid(),'{st}','127.0.0.1','{source['database']}','{ss}');
INSERT INTO kabipay_ops.organization(id,name,status) VALUES('{ids['organization']}','Synthetic signed payroll acceptance','ACTIVE');
INSERT INTO kabipay_ops.principal(id,display_name) VALUES('{principal}','Synthetic foreign preparer'),('{ids['checkerPrincipal']}','Synthetic independent checker');
INSERT INTO kabipay_ops.principal_login_link(id,principal_id,source_tenant_id,source_user_id,issuer,status,verified_at) VALUES
 ('{ids['sourceLink']}','{principal}','{st}','{source['local_user']}','kabipay-client','VERIFIED',NOW()),
 ('{ids['checkerLink']}','{ids['checkerPrincipal']}','{tt}','{target['checker']}','kabipay-client','VERIFIED',NOW());
INSERT INTO kabipay_ops.organization_company(id,organization_id,tenant_id,status,effective_from,installed_version,installed_hash,runtime_status) VALUES
 ('{ids['sourceMembership']}','{ids['organization']}','{st}','ACTIVE',NOW()-INTERVAL '1 day',1,'{hash_value}','ACTIVE'),
 ('{ids['targetMembership']}','{ids['organization']}','{tt}','ACTIVE',NOW()-INTERVAL '1 day',1,'{hash_value}','ACTIVE');
INSERT INTO kabipay_ops.organization_role(id,organization_id,name,status) VALUES('{ids['organizationRole']}','{ids['organization']}','Explicit prepare and generate','ACTIVE');
INSERT INTO kabipay_ops.organization_role_capability(organization_id,role_id,capability_code,employee_scope) SELECT '{ids['organization']}','{ids['organizationRole']}',code,'ALL' FROM unnest(ARRAY['payroll:read','payroll:prepare','payroll:generate']) code;
INSERT INTO kabipay_ops.principal_role_binding(id,organization_id,principal_id,role_id,status,effective_from) VALUES('{ids['binding']}','{ids['organization']}','{principal}','{ids['organizationRole']}','ACTIVE',NOW()-INTERVAL '1 day');
INSERT INTO kabipay_ops.role_binding_company(organization_id,binding_id,organization_company_id,activation_status,installed_hash) VALUES('{ids['organization']}','{ids['binding']}','{ids['targetMembership']}','ACTIVE','{hash_value}');
SET search_path={ts};
INSERT INTO organization_membership_installation(tenant_id,membership_id,organization_id,status,desired_status,version,configuration_hash) VALUES('{tt}','{ids['targetMembership']}','{ids['organization']}','ACTIVE','ACTIVE',1,'{hash_value}');
INSERT INTO organization_grant_installation(tenant_id,binding_id,organization_id,membership_id,principal_id,grant_version,membership_version,capabilities,configuration_hash) VALUES('{tt}','{ids['binding']}','{ids['organization']}','{ids['targetMembership']}','{principal}',1,1,'{json.dumps(caps)}','{hash_value}');
INSERT INTO actor_ref(tenant_id,principal_id,display_name,identity_version,last_verified_at) VALUES('{tt}','{principal}','Synthetic foreign preparer',1,NOW());
INSERT INTO payroll_cycle(id,tenant_id,name,year,month,status,payment_date) VALUES('{ids['cycle']}','{tt}','Signed foreign payroll',{year},{month},'DRAFT','{today}'),('{ids['revokedCycle']}','{tt}','Revoked signed payroll',{year},{month},'DRAFT','{today}');
INSERT INTO payroll_period_input(id,tenant_id,employee_id,year,month,input,revision,ready,updated_by) VALUES(gen_random_uuid(),'{tt}','{target['employee']}',{year},{month},'{json.dumps(input_value)}',1,TRUE,'{target['manager']}');
{';'.join(grants)};
COMMIT;'''
output = target_path.parent / 'organization-payroll-seed.sql'
output.write_text(seed, encoding='utf-8')
if '--apply' not in sys.argv:
    print('Reviewable exact synthetic signed-workflow seed:', output)
    raise SystemExit(0)
target_db.success(seed)
runtime = target_db.args.copy()
runtime[runtime.index('-U') + 1] = role
for statement, error in ((f'SELECT password_hash FROM {ts}."user" LIMIT 1', 'permission denied'),
                         (f'DELETE FROM {ts}.employee_liability_event WHERE false', 'permission denied'),
                         (f'UPDATE {ts}.organization_command_receipt SET principal_id=principal_id WHERE false', 'permission denied')):
    result = subprocess.run(runtime, input=statement, capture_output=True, text=True, check=False)
    assert result.returncode and error in result.stderr, result.stderr
record = dict(kind='owned-organization-payroll-workflow-v1', sourceManifest=str(manifest_path), sourceReceipt=str(source_path), targetReceipt=str(target_path), sourceUpgradeReceipt=str(upgrade_path), sourceMigrationSha256=upgrade['migrationReceiptSha256'], targetMigrationSha256=target_db.migration_receipt_digest(ts), sourcePrincipal=principal, **ids)
receipt = target_path.parent / 'organization-workflow.json'
receipt.write_text(json.dumps(record, indent=2), encoding='utf-8')
print('Exact signed-workflow identities and inputs ready:', receipt)
