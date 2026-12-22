"""Actual Expense commands in a separate restricted login of an owned fullchain.

Only synthetic catalogue/workflow/upload facts are seeded. Claims and approvals
must be created through the real Expense service by the native acceptance test.
"""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

assert sum(flag in sys.argv for flag in ('--refresh-workflow-lock', '--prepare-private-delivery')) <= 1
if '--prepare-private-delivery' in sys.argv:
    from prepare_financial_expense_delivery_fixture import prepare
    prepare(Path(sys.argv[1]).resolve(strict=True))
    sys.exit(0)

if '--refresh-workflow-lock' in sys.argv:
    from refresh_financial_expense_fixture import refresh_workflow_lock
    prior_sha = sys.argv[sys.argv.index('--prior-source-sha256') + 1] if '--prior-source-sha256' in sys.argv else None
    refresh_workflow_lock(Path(sys.argv[1]).resolve(strict=True), prior_sha)
    sys.exit(0)

source = Path(sys.argv[1]).resolve(strict=True)
record = json.loads(source.read_text(encoding='utf-8'))
assert record['kind'] == 'owned-financial-command-fixture-v1'
assert record['domain'] == 'payroll'
fixture = ControlsFixture(record['sourceManifest'], 'payroll')
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
directory = source.parent
assert source.name == 'financial-service.json'
assert directory == Path(record['directory']).resolve(strict=True)
assert directory.parent == Path(manifest['root']).resolve(strict=True)
assert re.fullmatch(r'financial-fullchain-[a-f0-9]{32}', directory.name)
assert record['database'] == manifest['databases']['payroll']
schema, tenant = record['schema'], str(uuid.UUID(record['tenant']))
assert uuid.UUID(tenant).int != 0
assert re.fullmatch(r'financial_chain_[0-9]{10,25}', schema)
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.migration_receipt_digest(schema) == record['migrationReceiptSha256']
assert fixture.success(f'SELECT COUNT(*) FROM {schema}.databasechangelog') == str(record['tenantReceipts'])
role = 'expense_native_' + directory.name.removeprefix('financial-fullchain-')[:16]
assert fixture.success(f"SELECT COUNT(*) FROM pg_roles WHERE rolname='{role}'") == '0'
assert not (directory / 'financial-expense-service.json').exists()
grants = (directory / 'financial-runtime-grants.sql').read_text(encoding='utf-8')
assert hashlib.sha256(grants.encode()).hexdigest() == record['runtimeContractSha256']
sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
from policy import REQUIRED_COMPANY_COLUMNS, REQUIRED_COMPANY_SEQUENCES

rights = deepcopy(REQUIRED_COMPANY_COLUMNS['hrms_company_expense'])

def add(table, operation, columns):
    existing = rights.setdefault(table, {}).setdefault(operation, [])
    assert isinstance(existing, list)
    existing[:] = sorted(set(existing) | set(columns.split()))

# These are the fixed typed ORM read/RETURNING projections used by the Expense
# submission, current independent approval, file checks and travel services.
from expense_business_columns import EXPENSE_BUSINESS_COMPANY_COLUMNS
for table, operations in EXPENSE_BUSINESS_COMPANY_COLUMNS['hrms_company_expense'].items():
    for operation, columns in operations.items():
        add(table, operation, ' '.join(columns))

def ident(value):
    assert re.fullmatch(r'[a-z][a-z_0-9]{0,62}', value)
    return '"' + value + '"'

sql = [f'CREATE ROLE {ident(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
       f'GRANT CONNECT ON DATABASE {ident(record["database"])} TO {ident(role)}',
       f'GRANT USAGE ON SCHEMA {ident(schema)} TO {ident(role)}']
for table, operations in sorted(rights.items()):
    for operation, columns in sorted(operations.items()):
        assert operation in ('select', 'insert', 'update', 'delete')
        projection = '' if columns is True else ' (' + ','.join(ident(c) for c in sorted(columns)) + ')'
        sql.append(f'GRANT {operation.upper()}{projection} ON {ident(schema)}.{ident(table)} TO {ident(role)}')
for sequence in REQUIRED_COMPANY_SEQUENCES.get('hrms_company_expense', []):
    assert sequence == 'company_event_outbox_source_position_seq'
    sql.append(f'GRANT USAGE ON SEQUENCE {ident(schema)}.{ident(sequence)} TO {ident(role)}')
sql.append(f'GRANT EXECUTE ON FUNCTION {ident(schema)}.hrms_payable_balance_v1(uuid,uuid,uuid) TO {ident(role)}')
ids = {name: str(uuid.uuid4()) for name in ('approverEmployee', 'expenseRole', 'category', 'file', 'expenseWorkflow', 'expenseStep', 'travelWorkflow', 'travelStep', 'approverAdmission')}
admission_seed = ''
classification_column, classification_value = '', ''
if fixture.success(f"SELECT to_regclass('{schema}.probation_admission') IS NOT NULL") == 't':
    policy = str(uuid.UUID(record['probationPolicy']))
    assert fixture.success(f"SELECT applicability_mode FROM {schema}.probation_policy_version WHERE tenant_id='{tenant}' AND id='{policy}' AND effective_from<='2020-01-01'") == 'NO_NEW_HIRES'
    admission_seed = f"""INSERT INTO probation_admission(id,tenant_id,employee_id,policy_id,business_date,employment_type,result,actor_user_id,actor_kind)
VALUES('{ids['approverAdmission']}','{tenant}','{ids['approverEmployee']}','{policy}','2020-01-01','PERMANENT','NOT_APPLICABLE','{record['checker']}','LOCAL');"""
    classification_column, classification_value = ',probation_classification', ",'NONE'"
seed = f"""SET LOCAL search_path={ident(schema)},public;
{admission_seed}
INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,employment_type,payroll_excluded{classification_column})
VALUES('{ids['approverEmployee']}','{tenant}','{record['checker']}','EXP-CHECK','Expense','Checker','ACTIVE','2020-01-01','PERMANENT',true{classification_value});
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['expenseRole']}','{tenant}','Explicit synthetic expense authority',false);
INSERT INTO user_role(user_id,role_id) VALUES('{record['user']}','{ids['expenseRole']}'),('{record['checker']}','{ids['expenseRole']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['expenseRole']}',id FROM permission WHERE (resource='expense' AND action IN ('view','create','approve','pay','tax_review','tax_configure')) OR (resource='travel' AND action IN ('view','create','approve'));
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) SELECT gen_random_uuid(),'{tenant}','{ids['expenseRole']}',resource,action,'ALL' FROM permission WHERE (resource='expense' AND action IN ('view','create','approve','pay','tax_review','tax_configure')) OR (resource='travel' AND action IN ('view','create','approve'));
INSERT INTO expense_category(id,tenant_id,name,code) VALUES('{ids['category']}','{tenant}','Actual synthetic expenses','OWNED_ACTUAL');
INSERT INTO file_storage(id,tenant_id,provider,storage_path,original_filename,mime_type,file_size_bytes,is_public,uploaded_by) VALUES('{ids['file']}','{tenant}','LOCAL','owned/synthetic-receipt.pdf','synthetic-receipt.pdf','application/pdf',128,false,'{record['user']}');
INSERT INTO workflow(id,tenant_id,name,entity_type,is_active) VALUES('{ids['expenseWorkflow']}','{tenant}','Owned actual expenses','EXPENSE',true),('{ids['travelWorkflow']}','{tenant}','Owned actual travel','TRAVEL_REQUEST',true);
INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip) VALUES('{ids['expenseStep']}','{tenant}','{ids['expenseWorkflow']}',1,'Independent expense checker','PERMISSION','expense:approve',false),('{ids['travelStep']}','{tenant}','{ids['travelWorkflow']}',1,'Independent travel checker','PERMISSION','travel:approve',false);
"""
fixture.success('BEGIN;\n' + ';\n'.join(sql) + ';\n' + seed + '\nCOMMIT;')
assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit FROM pg_roles WHERE rolname='{role}'") == 't'
assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_any_column_privilege('{role}','{schema}.payroll_review_state','INSERT') AND NOT has_any_column_privilege('{role}','{schema}.payroll_period_input','UPDATE') AND NOT has_any_column_privilege('{role}','{schema}.payroll_draft_calculation','UPDATE') AND NOT has_table_privilege('{role}','{schema}.employee_liability_event','DELETE')") == 't'
assert fixture.success(f"SELECT COUNT(*) FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname='{role}')") == '0'
runtime_sql = ';\n'.join(sql) + ';\n'
(directory / 'financial-expense-runtime.sql').write_text(runtime_sql, encoding='utf-8')
output = {**record, **ids, 'kind': 'owned-financial-expense-fixture-v1', 'runtimeRole': role,
          'sourceServiceReceipt': str(source), 'sourceServiceReceiptSha256': hashlib.sha256(source.read_bytes()).hexdigest(),
          'runtimeContractSha256': hashlib.sha256(runtime_sql.encode()).hexdigest()}
destination = directory / 'financial-expense-service.json'
destination.write_text(json.dumps(output, indent=2), encoding='utf-8')
print('Separate exact Expense runtime and synthetic source prerequisites verified:', destination)
