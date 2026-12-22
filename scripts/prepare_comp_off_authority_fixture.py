"""Seed two isolated comp-off race subjects in the exact reserved fullchain."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

source = Path(sys.argv[1]).resolve(strict=True)
assert len(sys.argv) in (3, 5), 'use <fullchain receipt> --failure-only|--human-review or <fullchain receipt> --apply-frozen <plan.json> <plan-sha256>'
if len(sys.argv) == 3:
    assert sys.argv[2] in ('--failure-only', '--human-review')
if len(sys.argv) == 5:
    assert sys.argv[2] == '--apply-frozen'
record = json.loads(source.read_text(encoding='utf-8-sig'))
assert record['kind'] == 'owned-controls-fullchain-v1' and record['domain'] == 'leave'
fixture = ControlsFixture(record['sourceManifest'], 'leave')
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
root = Path(manifest['root']).resolve(strict=True)
assert source.name == 'receipt.json' and source.parent.parent == root
assert re.fullmatch(r'fullchain-[a-f0-9]{32}', source.parent.name)
schema, tenant = record['schema'], record['tenant']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant and uuid.UUID(tenant).int
assert record['database'] == manifest['databases']['leave']
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(record['tenantReceipts'])
assert record['tenantReceipts'] in (312, 318, 321), 'unreviewed migration chain length'
assert fixture.migration_receipt_digest(schema) == record['migrationReceiptSha256']
assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='0151-001-attendance-approval-controls'") == '1'
if record['tenantReceipts'] == 321:
    assert fixture.success(f"SELECT count(DISTINCT id) FROM {schema}.databasechangelog WHERE id IN ('0159-021-rbac-link-identity','0159-salary-prepayment-correction','0159-training-attempts')") == '3'

def require_human_guards():
    assert record['tenantReceipts'] == 321, 'human fixture requires reviewed 0159 chain'
    triggers = fixture.success(f"SELECT count(*) FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_proc p ON p.oid=t.tgfoid JOIN pg_namespace pn ON pn.oid=p.pronamespace WHERE n.nspname='{schema}' AND pn.nspname=n.nspname AND NOT t.tgisinternal AND t.tgenabled IN ('O','A') AND (t.tgtype & 2)=2 AND (t.tgtype & 16)=16 AND ((c.relname='user_role' AND t.tgname='guard_user_role_link_identity' AND p.proname='guard_user_role_link_identity_v1') OR (c.relname='role_permission' AND t.tgname='guard_role_permission_link_identity' AND p.proname='guard_role_permission_link_identity_v1'))")
    assert triggers == '2', 'both RBAC identity update triggers must be enabled'
leave_type = fixture.success(f"SELECT id::text FROM {schema}.leave_type WHERE tenant_id='{tenant}' AND code='COMP_OFF' AND is_paid AND half_day_allowed AND NOT is_deleted")
assert str(uuid.UUID(leave_type)) == leave_type
assert fixture.success(f"SELECT count(*) FROM {schema}.permission WHERE resource='leave' AND action='manage'") == '1'
# Existing probation/history subjects and evidence are retained. Only the absent
# calendar prerequisite is installed; no current company policy is overwritten.
assert fixture.success(f"SELECT count(*) FROM {schema}.working_calendar_profile WHERE tenant_id='{tenant}'") == '0'
assert fixture.success(f"SELECT count(*) FROM {schema}.weekly_off_policy_version WHERE tenant_id='{tenant}' AND location_id IS NULL AND superseded_at IS NULL") == '0'
if len(sys.argv) == 5:
    plan_path = Path(sys.argv[3]).resolve(strict=True)
    plan_sha = sys.argv[4]
    assert re.fullmatch(r'[a-f0-9]{64}', plan_sha)
    assert hashlib.sha256(plan_path.read_bytes()).hexdigest() == plan_sha, 'reviewed plan changed'
    directory = plan_path.parent
    assert plan_path.name == 'plan.json' and directory.parent == source.parent
    assert re.fullmatch(r'comp-off-authority-[a-f0-9]{32}', directory.name)
    plan = json.loads(plan_path.read_text(encoding='utf-8'))
    assert plan['kind'] == 'owned-comp-off-frozen-plan-v1'
    result = plan['receipt']
    assert result['kind'] == 'owned-comp-off-authority-v1'
    purpose = result.get('purpose')
    assert purpose in ('evidence-failure-v1', 'human-review-v1'), 'unreviewed fixture purpose'
    if purpose == 'human-review-v1':
        require_human_guards()
    assert result['sourceReceipt'] == str(source)
    assert result['sourceReceiptSha256'] == hashlib.sha256(source.read_bytes()).hexdigest()
    for field in ('sourceManifest', 'migrationReceiptSha256', 'domain', 'database', 'schema', 'tenant', 'tenantReceipts'):
        assert result[field] == record[field]
    assert result['run'] == directory.name.removeprefix('comp-off-authority-')
    role = result['runtimeRole']
    assert role == 'compoff_auth_' + result['run'][:16]
    assert result['directory'] == str(directory)
    sql_path = (directory / 'seed.sql').resolve(strict=True)
    assert sql_path.parent == directory
    sql_bytes = sql_path.read_bytes()
    assert hashlib.sha256(sql_bytes).hexdigest() == plan['seedSha256'], 'reviewed seed changed'
    assert not (directory / 'receipt.json').exists(), 'fixture plan already applied'
    assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
    if fixture.success(f"SELECT to_regclass('{schema}.probation_admission') IS NOT NULL") == 't':
        assert fixture.success(f"SELECT count(*) FROM {schema}.probation_policy_version WHERE tenant_id='{tenant}'") == '0'
    fixture.success(sql_bytes.decode('utf-8'))
    assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_column_privilege('{role}','{schema}.user','is_active','UPDATE') AND NOT has_column_privilege('{role}','{schema}.permission_scope','scope_type','UPDATE') AND NOT has_table_privilege('{role}','{schema}.comp_off_auto_event','DELETE')") == 't'
    if purpose == 'evidence-failure-v1':
        assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user_role','user_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.user_role','role_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.role_permission','role_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.role_permission','permission_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_event','actor_user_id','INSERT') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_event','review_reason','INSERT') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_source','accepted_snapshot','UPDATE') AND NOT has_column_privilege('{role}','{schema}.comp_off_auto_source','rejected_snapshot','UPDATE')") == 't'
    else:
        assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user_role','role_id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.role_permission','permission_id','UPDATE') AND NOT has_table_privilege('{role}','{schema}.user_role','DELETE') AND NOT has_table_privilege('{role}','{schema}.role_permission','DELETE')") == 't'
        require_human_guards()
    target = directory / 'receipt.json'
    target.write_text(json.dumps(result, indent=2), encoding='utf-8')
    print('Exact reviewed comp-off fixture ready:', target)
    raise SystemExit(0)
zone = fixture.success(f"SELECT timezone FROM kabipay_ops.tenant WHERE id='{tenant}'")
assert re.fullmatch(r'(?:[A-Za-z_]+/[A-Za-z_]+|UTC)', zone)
worked = fixture.success(f"SELECT ((NOW() AT TIME ZONE '{zone}')::date-EXTRACT(ISODOW FROM NOW() AT TIME ZONE '{zone}')::int)::text")
assert re.fullmatch(r'\d{4}-\d{2}-\d{2}', worked)
run = uuid.uuid4().hex
directory = source.parent / ('comp-off-authority-' + run)
directory.mkdir()
role = 'compoff_auth_' + run[:16]
ids = {key: str(uuid.uuid4()) for key in ('actor', 'role', 'scope', 'shift', 'weeklyOff', 'probationPolicy')}
subjects = [{'employee': str(uuid.uuid4()), 'user': str(uuid.uuid4()), 'policy': str(uuid.uuid4()),
             'attendance': str(uuid.uuid4()), 'employeeShift': str(uuid.uuid4()), 'admission': str(uuid.uuid4())} for _ in range(2)]
assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
purpose = 'human-review-v1' if sys.argv[2] == '--human-review' else 'evidence-failure-v1'
if purpose == 'human-review-v1':
    require_human_guards()
# Exact failure-path subset of COMP_OFF, ATTENDANCE_EVIDENCE and
# MAINTENANCE_EARNING_COMPANY_COLUMNS. This is not a full worker-role fixture.
# employee UPDATE(id) is PostgreSQL's existing row-lock prerequisite; unlike
# the human approval projection, no RBAC table receives any write privilege.
rights = {
    'employee': {'select': {'id', 'tenant_id', 'is_deleted'}, 'update': {'id'}},
    'comp_off_employee_guard': {'select': {'tenant_id', 'employee_id', 'version'},
                                'insert': {'tenant_id', 'employee_id', 'version'}, 'update': {'version'}},
    'comp_off_auto_source': {'select': {'id', 'tenant_id', 'employee_id', 'worked_date', 'snapshot', 'status', 'detail', 'version'},
                             'update': {'status', 'detail', 'pending_units', 'version', 'updated_at'}},
    'comp_off_auto_event': {'insert': {'id', 'source_id', 'tenant_id', 'employee_id', 'worked_date', 'snapshot', 'delta_units', 'status', 'detail'}},
}
if purpose == 'human-review-v1':
    sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
    from feedback_columns import COMP_OFF
    from attendance_columns import LEAVE_APPROVAL_COMPANY_COLUMNS
    rights = {}
    for contract in (COMP_OFF, LEAVE_APPROVAL_COMPANY_COLUMNS):
        for table, operations in contract.items():
            for operation, columns in operations.items():
                rights.setdefault(table, {}).setdefault(operation, set()).update(columns)
statements = [f'CREATE ROLE "{role}" LOGIN NOINHERIT NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;',
              f'GRANT CONNECT ON DATABASE "{record["database"]}" TO "{role}";',
              f'GRANT USAGE ON SCHEMA "{schema}" TO "{role}";']
for table, operations in rights.items():
    assert re.fullmatch(r'[a-z_]+', table)
    for operation, columns in operations.items():
        assert operation in ('select', 'insert', 'update')
        assert all(re.fullmatch(r'[a-z_]+', column) for column in columns)
        projection = ','.join('"' + c + '"' for c in sorted(columns))
        statements.append(f'GRANT {operation.upper()} ({projection}) ON "{schema}"."{table}" TO "{role}";')
seed = f'''BEGIN; SET search_path={schema};
INSERT INTO "user"(id,tenant_id,username,email,password_hash) VALUES('{ids['actor']}','{tenant}','comp-off-actor-{run}','comp-off-{run}@example.invalid','synthetic-unused');
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['role']}','{tenant}','Synthetic comp-off authority {run}',false);
INSERT INTO user_role(user_id,role_id) VALUES('{ids['actor']}','{ids['role']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['role']}',id FROM permission WHERE resource='leave' AND action='manage';
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES('{ids['scope']}','{tenant}','{ids['role']}','leave','manage','ALL');
INSERT INTO working_calendar_profile(tenant_id,activation_date,revision,activated_by) VALUES('{tenant}','{worked}'::date-1,1,'{ids['actor']}');
INSERT INTO weekly_off_policy_version(id,tenant_id,effective_from,inherits_default,fixed_weekdays,saturday_ordinals,created_by) VALUES('{ids['weeklyOff']}','{tenant}','{worked}'::date-1,false,'[7]','[]','{ids['actor']}');
INSERT INTO shift(id,tenant_id,name,work_hours,is_night_shift) VALUES('{ids['shift']}','{tenant}','Comp-off race {run}',8,false);
'''
has_admission = fixture.success(f"SELECT to_regclass('{schema}.probation_admission') IS NOT NULL") == 't'
if has_admission:
    assert fixture.success(f"SELECT count(*) FROM {schema}.probation_policy_version WHERE tenant_id='{tenant}'") == '0'
    seed += f"""INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by,applicability_mode,employment_types) VALUES('{ids['probationPolicy']}','{tenant}',1,3,'HR_ONLY',NULL,'2020-01-01','Synthetic comp-off fixture has no probation requirement','{ids['actor']}','NO_NEW_HIRES','[]'::jsonb);\n"""
for index, subject in enumerate(subjects):
    employee, user = subject['employee'], subject['user']
    assert fixture.success(f"SELECT count(*) FROM {schema}.comp_off_auto_source WHERE employee_id='{employee}'") == '0'
    admission = f"INSERT INTO probation_admission(id,tenant_id,employee_id,policy_id,business_date,employment_type,result,actor_user_id,actor_kind) VALUES('{subject['admission']}','{tenant}','{employee}','{ids['probationPolicy']}','2020-01-01','FULL_TIME','NOT_APPLICABLE','{ids['actor']}','LOCAL');" if has_admission else ''
    classification_column, classification_value = (',probation_classification', ",'NONE'") if has_admission else ('', '')
    seed += f'''
INSERT INTO "user"(id,tenant_id,username,email,password_hash) VALUES('{user}','{tenant}','comp-off-subject-{run}-{index}','comp-off-subject-{run}-{index}@example.invalid','synthetic-unused');
{admission}
INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,employment_type,notice_period_days{classification_column}) VALUES('{employee}','{tenant}','{user}','CO{run[:16]}{index}','Synthetic','CompOff {index}','ACTIVE','2020-01-01','FULL_TIME',0{classification_value});
INSERT INTO employee_shift(id,tenant_id,employee_id,shift_id,effective_from) VALUES('{subject['employeeShift']}','{tenant}','{employee}','{ids['shift']}','{worked}');
INSERT INTO attendance(id,tenant_id,employee_id,work_date,check_in_time,check_out_time) VALUES('{subject['attendance']}','{tenant}','{employee}','{worked}','09:00','17:00');
INSERT INTO comp_off_policy(id,tenant_id,employee_id,leave_type_id,enabled,auto_activated_at,earning_approval_mode,validity_days,claim_deadline_days,allow_approved_leave_cancellation) VALUES('{subject['policy']}','{tenant}','{employee}','{leave_type}',true,'{worked}'::date-1,'DISCOVER_THEN_HR_APPROVE',30,7,false);
'''
seed += '\n' + '\n'.join(statements) + '\nCOMMIT;'
sql_path = directory / 'seed.sql'
sql_path.write_text(seed, encoding='utf-8')
result = dict(kind='owned-comp-off-authority-v1', sourceReceipt=str(source), sourceManifest=record['sourceManifest'],
              sourceReceiptSha256=hashlib.sha256(source.read_bytes()).hexdigest(), migrationReceiptSha256=record['migrationReceiptSha256'],
              tenantReceipts=record['tenantReceipts'], purpose=purpose, domain='leave', database=record['database'], schema=schema, tenant=tenant, directory=str(directory),
              run=run, runtimeRole=role, timezone=zone, workedDate=worked, subjects=subjects, **ids)
plan = {'kind': 'owned-comp-off-frozen-plan-v1', 'receipt': result,
        'seedSha256': hashlib.sha256(sql_path.read_bytes()).hexdigest()}
plan_path = directory / 'plan.json'
plan_path.write_text(json.dumps(plan, indent=2), encoding='utf-8')
print('Review seed and grants:', sql_path)
print('Frozen plan:', plan_path)
print('Frozen plan SHA-256:', hashlib.sha256(plan_path.read_bytes()).hexdigest())
