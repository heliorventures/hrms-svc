"""Exact receipt-owned EmployeeCreate setup; no database action during import."""
import argparse
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import uuid

WORKSPACE = Path(__file__).resolve().parents[2]
ADMISSION_MIGRATION = '0157-001-probation-applicability'
NATIVE_ACTORS = {
    'admin': [('employee', 'probation_manage')],
    'writer': [('employee', 'write')],
    'reviewer': [('role', 'manage'), ('prejoining', 'review'), ('employee', 'write')],
    'hr': [('employee', 'probation_hr')],
    'importer': [('employee', 'manage'), ('payroll', 'manage'), ('leave', 'manage')],
    'overrideImporter': [('employee', 'manage'), ('payroll', 'manage'), ('leave', 'manage'), ('employee', 'code_override')],
    'denied': [],
}
NATIVE_IDS = tuple(name + suffix for name in NATIVE_ACTORS for suffix in ('', 'Role')) + ('workflow', 'workflowStep', 'candidate')
SIGNED_IDS = ('sourceUser', 'sourceRole', 'organization', 'principal', 'sourceLink',
              'sourceMembership', 'targetMembership', 'organizationRole', 'binding',
              'policyAdmin', 'policyRole', 'workflow', 'workflowStep')


def read(path):
    return json.loads(Path(path).read_text(encoding='utf-8-sig'))


def write_seed_sql(path, sql):
    path.write_bytes(sql.encode('utf-8'))
    return hashlib.sha256(path.read_bytes()).hexdigest()


def uid(value):
    assert isinstance(value, str) and str(uuid.UUID(value)) == value and uuid.UUID(value).int
    return value


def identifier(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'


def load_inputs(manifest_path, source_path, target_path):
    paths = [Path(value).resolve(strict=True) for value in (manifest_path, source_path, target_path)]
    records = [read(path) for path in paths]
    validate_inputs(*paths, *records)
    assert Path(records[0]['root']).resolve(strict=True) == paths[0].parent
    for path, record in zip(paths[1:], records[1:]):
        assert Path(record['sourceManifest']).resolve(strict=True) == paths[0]
        assert Path(record['directory']).resolve(strict=True) == path.parent
    return (*paths, *records)


def validate_inputs(manifest_path, source_path, target_path, manifest, source, target):
    root = Path(manifest['root'])
    fixture_id = manifest['fixtureId']
    assert manifest['kind'] == 'owned-local-controls-fixture-v1'
    assert re.fullmatch(r'[a-f0-9]{32}', fixture_id)
    assert root.parent == WORKSPACE / '.codex-tmp' and root.name == 'controls-fixture-' + fixture_id
    assert manifest_path == root / 'manifest.json' and Path(manifest['data']) == root / 'data'
    assert manifest['host'] == '127.0.0.1' and manifest['user'] == 'controls_fixture'
    assert type(manifest['port']) is int and manifest['port'] == 52735
    database = 'hrms_controls_migration_' + fixture_id[:12]
    assert manifest['databases']['migration'] == database
    for path, record in ((source_path, source), (target_path, target)):
        assert path.name == 'receipt.json' and path.parent.parent == root
        assert re.fullmatch(r'fullchain-[a-f0-9]{32}', path.parent.name)
        assert record['kind'] == 'owned-controls-fullchain-v1' and record['domain'] == 'migration'
        assert record['database'] == database and record['sourceManifest'] == str(manifest_path)
        assert record['directory'] == str(path.parent)
        assert re.fullmatch(r'controls_chain_[0-9]{10,25}', record['schema'])
        uid(record['tenant'])
        assert type(record['tenantReceipts']) is int and record['tenantReceipts'] > 0
        assert re.fullmatch(r'[a-f0-9]{64}', record['migrationReceiptSha256'])
    assert source_path != target_path and source['schema'] != target['schema'] and source['tenant'] != target['tenant']
    assert source['tenantReceipts'] == target['tenantReceipts'], 'Require the same registered final chain'


def runtime_contract():
    # This is an explicit fixture subset of reviewed caller contracts, never a
    # schema-reflected grant. Employee SELECT/INSERT are its actual ORM model.
    sys.path.insert(0, str(WORKSPACE / 'hrms-database/provisioning/runtime-grants'))
    from organization_payroll_columns import ORGANIZATION_PAYROLL_COLUMNS
    from organization_employee_columns import ORGANIZATION_EMPLOYEE_COLUMNS
    from control_columns import CONTROL_COMPANY_COLUMNS
    from probation_columns import PROBATION_COMPANY_COLUMNS, ACTOR_LOCKS
    from feedback_columns import FEEDBACK_COMPANY_COLUMNS
    transport = ORGANIZATION_PAYROLL_COLUMNS['hrms_company_payroll']
    names = ('actor_ref', 'organization_membership_installation',
             'organization_grant_installation', 'organization_resource_version',
             'organization_command_receipt', 'organization_business_actor',
             'company_event_outbox', 'management_assignment', 'organization_fact_bootstrap')
    rights = {name: deepcopy(transport[name]) for name in names}
    for name in ('employee_code_policy', 'employee_code_audit'):
        rights[name] = deepcopy(CONTROL_COMPANY_COLUMNS['hrms_company_employee'][name])
    rights['employee_code_policy']['update'] = ['high_water']
    del rights['employee_code_audit']['select']  # postconditions use fixture owner
    employee = ('id tenant_id user_id department_id designation_id cost_center_id location_id '
                'reporting_manager_id employee_code first_name last_name date_of_birth gender '
                'marital_status blood_group nationality employment_type status date_of_joining '
                'probation_end_date notice_period_days emergency_contact_name emergency_contact_phone '
                'emergency_contact_relation personal_phone current_address permanent_address '
                'uan_number esic_number is_deleted deleted_at deleted_by created_at updated_at').split()
    rights['employee'] = {'select': employee, 'insert': employee.copy(), 'update': ['id']}
    rights['department'] = {'select': ['id', 'tenant_id', 'name', 'is_deleted']}
    rights['designation'] = {'select': ['id', 'tenant_id', 'title', 'is_deleted']}
    for table, operations in ORGANIZATION_EMPLOYEE_COLUMNS['hrms_company_employee'].items():
        for operation, columns in operations.items():
            target = rights.setdefault(table, {}).setdefault(operation, [])
            target.extend(column for column in columns if column not in target)
    # Automatic REQUIRED admission and real authenticated policy configuration.
    # No HOD/HR decision, release or historical import rights are needed here.
    probation = PROBATION_COMPANY_COLUMNS['hrms_company_employee']
    selected = {name: deepcopy(probation[name]) for name in (
        'user', 'workflow', 'workflow_step', 'probation_policy_version',
        'probation_admission', 'probation_case_revision', 'workflow_instance',
        'probation_notification_occurrence', 'notification')}
    selected.update(deepcopy(ACTOR_LOCKS))
    selected['user']['select'] = probation['user']['select'].copy()
    selected['employee'] = {'select': probation['employee']['select'].copy(),
                            'update': ['probation_end_date', 'probation_classification', 'probation_revision', 'updated_at']}
    selected['probation_case_revision']['update'] = ['state']
    selected['workflow_instance'].pop('update', None)
    selected['employee_probation_audit'] = {'insert': deepcopy(FEEDBACK_COMPANY_COLUMNS['hrms_company_employee']['employee_probation_audit']['insert'])}
    for table, operations in selected.items():
        for operation, columns in operations.items():
            target = rights.setdefault(table, {}).setdefault(operation, [])
            target.extend(column for column in columns if column not in target)
    return rights


def validate_native_inputs(manifest_path, target_path, manifest, target):
    root = Path(manifest['root'])
    fixture_id = manifest['fixtureId']
    assert manifest['kind'] == 'owned-local-controls-fixture-v1'
    assert re.fullmatch(r'[a-f0-9]{32}', fixture_id)
    assert root.parent == WORKSPACE / '.codex-tmp' and root.name == 'controls-fixture-' + fixture_id
    assert manifest_path == root / 'manifest.json' and Path(manifest['data']) == root / 'data'
    assert manifest['host'] == '127.0.0.1' and manifest['user'] == 'controls_fixture'
    assert type(manifest['port']) is int and manifest['port'] == 52735
    database = 'hrms_controls_migration_' + fixture_id[:12]
    assert manifest['databases']['migration'] == database
    assert target_path.name == 'receipt.json' and target_path.parent.parent == root
    assert re.fullmatch(r'fullchain-[a-f0-9]{32}', target_path.parent.name)
    assert target['kind'] == 'owned-controls-fullchain-v1' and target['domain'] == 'migration'
    assert target['database'] == database and target['sourceManifest'] == str(manifest_path)
    assert target['directory'] == str(target_path.parent)
    assert re.fullmatch(r'controls_chain_[0-9]{10,25}', target['schema'])
    uid(target['tenant'])
    assert type(target['tenantReceipts']) is int and target['tenantReceipts'] > 0
    assert re.fullmatch(r'[a-f0-9]{64}', target['migrationReceiptSha256'])


def native_runtime_contract():
    rights = runtime_contract()
    for name in ('actor_ref', 'organization_command_receipt', 'organization_business_actor'):
        rights.pop(name, None)
    from organization_employee_columns import ORGANIZATION_EMPLOYEE_COLUMNS
    for name in ('organization_membership_installation', 'organization_grant_installation'):
        # Local inserts still execute invoker capture/lifecycle functions. Retain
        # their exact production reads, without organization transport lock rights.
        rights[name] = deepcopy(ORGANIZATION_EMPLOYEE_COLUMNS['hrms_company_employee'][name])
    from probation_columns import PROBATION_COMPANY_COLUMNS
    from control_columns import CONTROL_COMPANY_COLUMNS
    probation = PROBATION_COMPANY_COLUMNS['hrms_company_employee']
    for name in ('employee', 'department', 'workflow', 'workflow_step', 'workflow_instance',
                 'workflow_action', 'probation_policy_version', 'probation_admission',
                 'probation_admission_review', 'probation_case_revision', 'probation_outcome_event'):
        for operation, columns in probation[name].items():
            target = rights.setdefault(name, {}).setdefault(operation, [])
            target.extend(column for column in columns if column not in target)
    for name in ('employee_create_receipt', 'role'):
        # ORM projections must not replace the current-authority row-lock grant.
        target = rights.setdefault(name, {}).setdefault('select', [])
        target.extend(column for column in CONTROL_COMPANY_COLUMNS['hrms_company_employee'][name]['select'] if column not in target)
    rights['employee_create_receipt']['insert'] = CONTROL_COMPANY_COLUMNS['hrms_company_employee']['employee_create_receipt']['insert'].copy()
    # Actual login ORM duplicate lookup and INSERT RETURNING project this model.
    # Synthetic values only; neither test output nor receipts contain credentials.
    user = ('id tenant_id username email password_hash must_change_password is_active mfa_enabled '
            'mfa_secret last_login_at is_deleted deleted_at deleted_by created_at updated_at').split()
    rights['user']['select'] = user
    rights['user']['insert'] = user.copy()
    rights['user_role']['insert'] = ['user_id', 'role_id', 'assigned_at']
    rights['user_role']['select'].append('assigned_at')
    candidate = ('id tenant_id email status revision config answers feedback invitation_digest expires_at '
                 'employee_id created_by updated_by created_at updated_at').split()
    rights['prejoining_candidate'] = {'select': candidate, 'update': ['status', 'revision', 'feedback', 'employee_id', 'invitation_digest', 'updated_by', 'updated_at']}
    event = 'id tenant_id candidate_id revision action snapshot actor_id created_at'.split()
    rights['prejoining_event'] = {'select': event, 'insert': event.copy()}
    rights['prejoining_document'] = {'select': 'id tenant_id candidate_id requirement_id filename mime_type bytes is_current created_at'.split()}
    # DOJ/type-only generic edits must not write a linked identity. Explicit
    # login provisioning is outside these local matrix operations.
    # Conversion copies only explicitly present profile answers.
    rights['employee']['update'].extend('date_of_birth gender blood_group nationality personal_phone current_address permanent_address emergency_contact_name emergency_contact_phone emergency_contact_relation'.split())
    return rights


def native_seed_sql(target, ids, role):
    assert set(ids) == set(NATIVE_IDS) and len(set(ids.values())) == len(ids)
    for value in ids.values():
        uid(value)
    schema, tenant = target['schema'], target['tenant']
    qrole = identifier(role)
    statements = ['BEGIN', f'SET LOCAL search_path={identifier(schema)}']
    for actor, permissions in NATIVE_ACTORS.items():
        user_id, role_id = ids[actor], ids[actor + 'Role']
        statements.extend([
            f'''INSERT INTO "user"(id,tenant_id,username,email,password_hash,is_active,is_deleted,must_change_password) VALUES('{user_id}','{tenant}','e1-{actor}-{user_id}','{actor}@example.invalid','synthetic-unused',true,false,false)''',
            f"INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{role_id}','{tenant}','Explicit synthetic E1 {actor}',false)",
            f"INSERT INTO user_role(user_id,role_id) VALUES('{user_id}','{role_id}')",
        ])
        for resource, action in permissions:
            statements.extend([
                f"INSERT INTO role_permission(role_id,permission_id) SELECT '{role_id}',id FROM permission WHERE resource='{resource}' AND action='{action}'",
                f"INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES(gen_random_uuid(),'{tenant}','{role_id}','{resource}','{action}','ALL')",
            ])
    statements.extend([
        f"INSERT INTO workflow(id,tenant_id,name,entity_type,is_active) VALUES('{ids['workflow']}','{tenant}','Actual native HR-only probation','PROBATION_CONFIRMATION',true)",
        f"INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip) VALUES('{ids['workflowStep']}','{tenant}','{ids['workflow']}',1,'Independent HR decision','PERMISSION','employee:probation_hr',false)",
    ])
    # Submitted candidate inputs are setup, never conversion/review evidence.
    config = json.dumps({'expiryHours': 48, 'fields': [{'key': key, 'label': key, 'required': True} for key in ('firstName', 'lastName', 'email')], 'documents': []})
    for key in ('candidate',):
        email = key.lower() + '@example.invalid'
        answers = json.dumps({'firstName': key, 'lastName': 'Owned', 'email': email})
        statements.append(f"INSERT INTO prejoining_candidate(id,tenant_id,email,status,revision,config,answers,created_by,created_at,updated_at) VALUES('{ids[key]}','{tenant}','{email}','SUBMITTED',0,'{config}','{answers}','{ids['reviewer']}',now(),now())")
    statements.extend([
        f"INSERT INTO kabipay_ops.tenant_subscription(id,tenant_id,module_id,status,activated_at) SELECT gen_random_uuid(),'{tenant}',id,'ACTIVE',CURRENT_DATE-1 FROM kabipay_ops.module WHERE code='EMPLOYEE'",
        f'CREATE ROLE {qrole} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
        f'GRANT CONNECT ON DATABASE {identifier(target["database"])} TO {qrole}',
        f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {qrole}',
    ])
    for table, operations in native_runtime_contract().items():
        for operation, columns in operations.items():
            statements.append(f'GRANT {operation.upper()} ({",".join(identifier(c) for c in columns)}) ON {identifier(schema)}.{identifier(table)} TO {qrole}')
    statements.append(f'GRANT USAGE ON SEQUENCE {identifier(schema)}.company_event_outbox_source_position_seq TO {qrole}')
    return ';\n'.join([*statements, 'COMMIT']) + ';\n'


def native_main(argv):
    parser = argparse.ArgumentParser(description='Prepare one NEW final-chain local admission target only')
    parser.add_argument('manifest')
    parser.add_argument('target_receipt')
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args(argv)
    manifest_path, target_path = [Path(value).resolve(strict=True) for value in (args.manifest, args.target_receipt)]
    manifest, target = read(manifest_path), read(target_path)
    validate_native_inputs(manifest_path, target_path, manifest, target)
    assert Path(manifest['root']).resolve(strict=True) == manifest_path.parent
    assert Path(target['directory']).resolve(strict=True) == target_path.parent
    from owned_controls_fixture import ControlsFixture
    fixture = ControlsFixture(manifest_path, 'migration')
    assert Path(fixture.success('SHOW data_directory')).resolve(strict=True) == Path(manifest['data']).resolve(strict=True)
    schema, tenant = target['schema'], target['tenant']
    assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
    assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(target['tenantReceipts'])
    assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='{ADMISSION_MIGRATION}'") == '1'
    assert fixture.migration_receipt_digest(schema) == target['migrationReceiptSha256']
    assert fixture.success(f"SELECT count(*) FROM kabipay_ops.tenant_database WHERE tenant_id='{tenant}' AND db_name='{target['database']}' AND schema_name='{schema}'") == '1'
    for table in ('employee', '"user"', 'employee_code_policy', 'employee_code_audit', 'employee_create_receipt', 'probation_policy_version', 'probation_admission', 'probation_admission_review', 'probation_case_revision', 'prejoining_candidate'):
        assert fixture.success(f'SELECT count(*) FROM {schema}.{table}') == '0', 'Refuse consumed native target'
    for permissions in NATIVE_ACTORS.values():
        for resource, action in permissions:
            assert fixture.success(f"SELECT count(*) FROM {schema}.permission WHERE resource='{resource}' AND action='{action}'") == '1', 'Require actual exact permission catalogue'
    role = 'probation_admission_native_' + target_path.parent.name.removeprefix('fullchain-')[:16]
    assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
    receipt = target_path.parent / 'probation-admission.json'
    assert not receipt.exists(), 'Never overwrite a consumed native receipt'
    ids = {name: str(uuid.uuid4()) for name in NATIVE_IDS}
    sql = native_seed_sql(target, ids, role)
    sql_path = target_path.parent / 'probation-admission-seed.sql'
    seed_sha256 = write_seed_sql(sql_path, sql)
    print('Reviewable exact local admission setup:', sql_path)
    if not args.apply:
        return
    fixture.success(sql)
    runtime = fixture.args.copy()
    runtime[runtime.index('-U') + 1] = role
    denials = []
    for query in ('UPDATE probation_admission SET result=result WHERE false',
                  'DELETE FROM probation_admission WHERE false',
                  'UPDATE probation_admission_review SET reason=reason WHERE false',
                  'DELETE FROM employee_code_audit WHERE false'):
        result = subprocess.run(runtime, input=f'SET search_path={schema};{query}', capture_output=True, text=True, check=False)
        assert result.returncode and 'permission denied' in result.stderr, 'Native runtime history protection missing'
        denials.append(result.stderr)
    (target_path.parent / 'probation-admission-denials.log').write_text('\n'.join(denials), encoding='utf-8')
    record = dict(kind='owned-probation-admission-native-v1', sourceManifest=str(manifest_path),
                  manifestSha256=hashlib.sha256(manifest_path.read_bytes()).hexdigest(),
                  targetReceipt=str(target_path), targetReceiptSha256=hashlib.sha256(target_path.read_bytes()).hexdigest(),
                  targetMigrationSha256=target['migrationReceiptSha256'], runtimeRole=role,
                  runtimeContractSha256=seed_sha256, **ids)
    receipt.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Owned final-chain native admission fixture:', receipt)


def seed_sql(source, target, ids, role):
    ss, ts, st, tt = source['schema'], target['schema'], source['tenant'], target['tenant']
    for value in ids.values():
        uid(value)
    assert len(set(ids.values())) == len(ids)
    qrole = identifier(role)
    grants = [f'CREATE ROLE {qrole} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
              f'GRANT CONNECT ON DATABASE {identifier(target["database"])} TO {qrole}',
              f'GRANT USAGE ON SCHEMA {identifier(ts)} TO {qrole}']
    for table, operations in runtime_contract().items():
        for operation, columns in operations.items():
            assert columns and isinstance(columns, list)
            grants.append(f'GRANT {operation.upper()} ({",".join(identifier(c) for c in columns)}) ON {identifier(ts)}.{identifier(table)} TO {qrole}')
    grants.append(f'GRANT USAGE ON SEQUENCE {identifier(ts)}.company_event_outbox_source_position_seq TO {qrole}')
    capability = json.dumps([{'code': 'employee:manage', 'employee_scope': 'ALL'}])
    configuration = hashlib.sha256(json.dumps(ids, sort_keys=True).encode()).hexdigest()
    return f'''BEGIN;
SET LOCAL search_path={ss};
INSERT INTO "user"(id,tenant_id,username,email,password_hash,is_active,is_deleted,must_change_password)
 VALUES('{ids['sourceUser']}','{st}','e6-source-{ids['sourceUser']}','e6-source@example.invalid','synthetic-unused',true,false,false);
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['sourceRole']}','{st}','Explicit synthetic E6 source',false);
INSERT INTO user_role(user_id,role_id) VALUES('{ids['sourceUser']}','{ids['sourceRole']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['sourceRole']}',id FROM permission WHERE resource='employee' AND action='manage';
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type)
 VALUES(gen_random_uuid(),'{st}','{ids['sourceRole']}','employee','manage','ALL');
INSERT INTO kabipay_ops.organization(id,name,status) VALUES('{ids['organization']}','Synthetic signed E6 acceptance','ACTIVE');
INSERT INTO kabipay_ops.principal(id,display_name) VALUES('{ids['principal']}','Synthetic foreign E6 creator');
INSERT INTO kabipay_ops.principal_login_link(id,principal_id,source_tenant_id,source_user_id,issuer,status,verified_at)
 VALUES('{ids['sourceLink']}','{ids['principal']}','{st}','{ids['sourceUser']}','kabipay-client','VERIFIED',NOW());
INSERT INTO kabipay_ops.organization_company(id,organization_id,tenant_id,status,effective_from,installed_version,installed_hash,runtime_status) VALUES
 ('{ids['sourceMembership']}','{ids['organization']}','{st}','ACTIVE',NOW()-INTERVAL '1 day',1,'{configuration}','ACTIVE'),
 ('{ids['targetMembership']}','{ids['organization']}','{tt}','ACTIVE',NOW()-INTERVAL '1 day',1,'{configuration}','ACTIVE');
INSERT INTO kabipay_ops.organization_role(id,organization_id,name,status) VALUES('{ids['organizationRole']}','{ids['organization']}','Explicit synthetic E6 create','ACTIVE');
INSERT INTO kabipay_ops.organization_role_capability(organization_id,role_id,capability_code,employee_scope)
 VALUES('{ids['organization']}','{ids['organizationRole']}','employee:manage','ALL');
INSERT INTO kabipay_ops.principal_role_binding(id,organization_id,principal_id,role_id,status,effective_from)
 VALUES('{ids['binding']}','{ids['organization']}','{ids['principal']}','{ids['organizationRole']}','ACTIVE',NOW()-INTERVAL '1 day');
INSERT INTO kabipay_ops.role_binding_company(organization_id,binding_id,organization_company_id,activation_status,installed_hash)
 VALUES('{ids['organization']}','{ids['binding']}','{ids['targetMembership']}','ACTIVE','{configuration}');
SET LOCAL search_path={ts};
INSERT INTO "user"(id,tenant_id,username,email,password_hash,is_active,is_deleted,must_change_password)
 VALUES('{ids['policyAdmin']}','{tt}','e1-policy-{ids['policyAdmin']}','e1-policy@example.invalid','synthetic-unused',true,false,false);
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['policyRole']}','{tt}','Explicit synthetic policy administration',false);
INSERT INTO user_role(user_id,role_id) VALUES('{ids['policyAdmin']}','{ids['policyRole']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['policyRole']}',id FROM permission WHERE resource='employee' AND action='probation_manage';
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type)
 VALUES(gen_random_uuid(),'{tt}','{ids['policyRole']}','employee','probation_manage','ALL');
INSERT INTO workflow(id,tenant_id,name,entity_type,is_active)
 VALUES('{ids['workflow']}','{tt}','Actual synthetic HR-only probation','PROBATION_CONFIRMATION',true);
INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip)
 VALUES('{ids['workflowStep']}','{tt}','{ids['workflow']}',1,'Independent HR decision','PERMISSION','employee:probation_hr',false);
INSERT INTO organization_membership_installation(tenant_id,membership_id,organization_id,status,desired_status,version,configuration_hash)
 VALUES('{tt}','{ids['targetMembership']}','{ids['organization']}','ACTIVE','ACTIVE',1,'{configuration}');
INSERT INTO organization_grant_installation(tenant_id,binding_id,organization_id,membership_id,principal_id,grant_version,membership_version,capabilities,configuration_hash)
 VALUES('{tt}','{ids['binding']}','{ids['organization']}','{ids['targetMembership']}','{ids['principal']}',1,1,'{capability}','{configuration}');
INSERT INTO actor_ref(tenant_id,principal_id,display_name,identity_version,last_verified_at)
 VALUES('{tt}','{ids['principal']}','Synthetic foreign E6 creator',1,NOW());
INSERT INTO kabipay_ops.tenant_subscription(id,tenant_id,module_id,status,activated_at)
 SELECT gen_random_uuid(),'{tt}',id,'ACTIVE',CURRENT_DATE-1 FROM kabipay_ops.module WHERE code='EMPLOYEE';
{';'.join(grants)};
COMMIT;'''


def signed_review(manifest_path, source_path, target_path, source, target, ids):
    assert set(ids) == set(SIGNED_IDS)
    role = 'org_employee_native_' + target_path.parent.name.removeprefix('fullchain-')[:16]
    sql = seed_sql(source, target, ids, role)
    record = dict(kind='owned-organization-employee-setup-review-v1',
                  sourceManifest=str(manifest_path), manifestSha256=hashlib.sha256(manifest_path.read_bytes()).hexdigest(),
                  sourceReceipt=str(source_path), sourceReceiptSha256=hashlib.sha256(source_path.read_bytes()).hexdigest(),
                  targetReceipt=str(target_path), targetReceiptSha256=hashlib.sha256(target_path.read_bytes()).hexdigest(),
                  runtimeRole=role, ids=ids, runtimeContract=runtime_contract(),
                  sqlSha256=hashlib.sha256(sql.encode('utf-8')).hexdigest())
    return record, sql


def validated_signed_review(path, manifest_path, source_path, target_path, source, target):
    record = read(path)
    expected, sql = signed_review(manifest_path, source_path, target_path, source, target, record['ids'])
    assert record == expected, 'Reviewed signed setup inputs or source profile changed'
    assert path.with_suffix('.sql').read_bytes() == sql.encode('utf-8'), 'Reviewed exact SQL changed'
    return record, sql


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('manifest')
    parser.add_argument('source_receipt')
    parser.add_argument('target_receipt')
    parser.add_argument('--apply', action='store_true')
    review_options = parser.add_mutually_exclusive_group()
    review_options.add_argument('--review-output', help='Write exact SQL/profile review without connecting to PostgreSQL')
    review_options.add_argument('--review-plan', help='Apply the identical previously reviewed SQL/profile')
    args = parser.parse_args()
    manifest_path, source_path, target_path, manifest, source, target = load_inputs(
        args.manifest, args.source_receipt, args.target_receipt)
    if args.review_output:
        assert not args.apply, 'Source review never applies setup'
        output = Path(args.review_output).resolve()
        expected_parent = WORKSPACE / '.superpowers/sdd/configurable-controls-20261217'
        assert output.parent == expected_parent.resolve(strict=True) and output.name == 'organization-employee-signed-setup-review.json'
        assert not output.exists() and not output.with_suffix('.sql').exists()
        ids = {name: str(uuid.uuid4()) for name in SIGNED_IDS}
        record, sql = signed_review(manifest_path, source_path, target_path, source, target, ids)
        with output.with_suffix('.sql').open('xb') as handle:
            handle.write(sql.encode('utf-8'))
        with output.open('x', encoding='utf-8', newline='\n') as handle:
            json.dump(record, handle, indent=2)
        print('Source-only signed SQL/profile review:', output)
        return
    reviewed = None
    if args.review_plan:
        review_path = Path(args.review_plan).resolve(strict=True)
        assert review_path.parent == (WORKSPACE / '.superpowers/sdd/configurable-controls-20261217').resolve(strict=True)
        assert review_path.name == 'organization-employee-signed-setup-review.json'
        reviewed = validated_signed_review(review_path, manifest_path, source_path, target_path, source, target)
    assert not args.apply or reviewed, 'Signed apply requires the exact source-reviewed plan'
    from owned_controls_fixture import ControlsFixture
    fixture = ControlsFixture(manifest_path, 'migration')
    assert Path(fixture.success('SHOW data_directory')).resolve(strict=True) == Path(manifest['data']).resolve(strict=True)
    for record in (source, target):
        schema, tenant = record['schema'], record['tenant']
        assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
        assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(record['tenantReceipts'])
        assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='{ADMISSION_MIGRATION}'") == '1'
        assert fixture.migration_receipt_digest(schema) == record['migrationReceiptSha256']
        assert fixture.success(f"SELECT count(*) FROM kabipay_ops.tenant_database WHERE tenant_id='{tenant}' AND db_name='{record['database']}' AND schema_name='{schema}'") == '1'
        for table in ('employee', 'employee_code_policy', 'employee_code_audit', 'organization_command_receipt', 'organization_membership_installation', 'organization_grant_installation', 'probation_policy_version', 'probation_admission', 'probation_case_revision'):
            assert fixture.success(f'SELECT count(*) FROM {schema}.{table}') == '0', 'Refuse an already used schema'
        assert fixture.success(f'SELECT count(*) FROM {schema}."user"') == '0'
    directory = target_path.parent
    role = 'org_employee_native_' + directory.name.removeprefix('fullchain-')[:16]
    assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
    assert not (directory / 'organization-employee.json').exists(), 'Never overwrite a setup receipt'
    ids = reviewed[0]['ids'] if reviewed else {name: str(uuid.uuid4()) for name in SIGNED_IDS}
    sql = reviewed[1] if reviewed else seed_sql(source, target, ids, role)
    sql_path = directory / 'organization-employee-seed.sql'
    seed_sha256 = write_seed_sql(sql_path, sql)
    print('Reviewable exact Employee fixture:', sql_path)
    if not args.apply:
        return
    fixture.success(sql)
    runtime = fixture.args.copy()
    runtime[runtime.index('-U') + 1] = role
    denials = []
    for query in ('SELECT password_hash FROM "user" LIMIT 1',
                  'UPDATE employee_code_audit SET snapshot=snapshot WHERE false',
                  'DELETE FROM employee_code_audit WHERE false',
                  'UPDATE organization_command_receipt SET outcome=outcome WHERE false',
                  'DELETE FROM company_event_outbox WHERE false',
                  'UPDATE probation_admission SET result=result WHERE false',
                  'UPDATE organization_grant_installation SET capabilities=capabilities WHERE false'):
        result = subprocess.run(runtime, input=f'SET search_path={target["schema"]};{query}', capture_output=True, text=True, check=False)
        assert result.returncode and 'permission denied' in result.stderr, 'Restricted runtime did not deny protected action'
        denials.append(result.stderr)
    (directory / 'organization-employee-denials.log').write_text('\n'.join(denials), encoding='utf-8')
    record = dict(kind='owned-organization-employee-workflow-v1', sourceManifest=str(manifest_path),
                  manifestSha256=hashlib.sha256(manifest_path.read_bytes()).hexdigest(),
                  sourceReceipt=str(source_path), targetReceipt=str(target_path),
                  sourceReceiptSha256=hashlib.sha256(source_path.read_bytes()).hexdigest(),
                  targetReceiptSha256=hashlib.sha256(target_path.read_bytes()).hexdigest(),
                  sourceMigrationSha256=source['migrationReceiptSha256'], targetMigrationSha256=target['migrationReceiptSha256'],
                  runtimeRole=role, runtimeContractSha256=seed_sha256, **ids)
    record['policySetup'] = 'authenticated-production-policy-service'
    receipt = directory / 'organization-employee.json'
    receipt.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Owned signed Employee fixture ready:', receipt)


if __name__ == '__main__':
    if len(sys.argv) > 1 and sys.argv[1] == 'local-native':
        native_main(sys.argv[2:])
    else:
        main()
