"""Prepare a restricted salary-correction fixture from an explicit fresh full-chain receipt."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

receipt_path = Path(sys.argv[1]).resolve(strict=True)
reviewed_source = Path(sys.argv[2]).resolve(strict=True)
receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
reviewed = json.loads(reviewed_source.read_text(encoding='utf-8-sig'))
assert reviewed['kind'] == 'payment-fixture-source-receipt-v1'
manifest_path = Path(receipt['sourceManifest']).resolve(strict=True)
manifest = json.loads(manifest_path.read_text(encoding='utf-8-sig'))
fixture = ControlsFixture(manifest_path, 'leave')
assert receipt['kind'] == 'owned-controls-fullchain-v1' and receipt['domain'] == 'leave'
assert receipt['database'] == manifest['databases']['leave']
assert receipt_path.name == 'receipt.json' and receipt_path.parent.parent == Path(manifest['root']).resolve()
assert re.fullmatch(r'fullchain-[a-f0-9]{32}', receipt_path.parent.name)
schema, tenant = receipt['schema'], receipt['tenant']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant and uuid.UUID(tenant).int
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(receipt['tenantReceipts'])
assert fixture.migration_receipt_digest(schema) == receipt['migrationReceiptSha256']
assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='0159-salary-prepayment-correction'") == '1'
assert fixture.success(f'SELECT count(*) FROM {schema}.employee') == '0'
assert fixture.success(f'SELECT count(*) FROM {schema}.payroll_cycle') == '0'
sources = ['hrms-database/changelog/migrations/0159_salary_prepayment_correction/salary_prepayment_correction.xml',
           'hrms-database/provisioning/runtime-grants/payables_columns.py',
           'hrms-svc/crates/kabipay-payables/src/salary_correction.rs',
           'hrms-svc/crates/kabipay-payables/src/salary_correction_split.rs',
           'hrms-svc/crates/kabipay-payables/tests/salary_correction_owned.rs',
           'hrms-svc/crates/kabipay-payroll/src/services/salary_refund_cash_tests.rs',
           'hrms-svc/scripts/prepare_salary_correction_owned.py']
hashes = {name: hashlib.sha256((fixture.workspace / name).read_bytes()).hexdigest() for name in sources}
for name in sources[:4]:
    assert reviewed['sources'][name] == hashes[name], f'reviewed source changed: {name}'
for name, expected in reviewed['sources'].items():
    path = (fixture.workspace / name).resolve(strict=True)
    path.relative_to(fixture.workspace)
    assert hashlib.sha256(path.read_bytes()).hexdigest() == expected, f'reviewed source changed: {name}'
ids = {name: str(uuid.uuid4()) for name in ('user', 'checker', 'employee', 'cycle', 'slip', 'partialCycle', 'partialSlip', 'role', 'probationPolicy', 'admission')}
role = 'salary_native_' + receipt_path.parent.name.removeprefix('fullchain-')[:16]
assert re.fullmatch(r'salary_native_[a-f0-9]{16}', role)
assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
fixture.success(f'''BEGIN; SET search_path={schema};
INSERT INTO "user"(id,tenant_id,username,email,password_hash) VALUES
 ('{ids['user']}','{tenant}','salary-correction-maker','salary-correction-maker@example.invalid','synthetic-unused'),
 ('{ids['checker']}','{tenant}','salary-correction-checker','salary-correction-checker@example.invalid','synthetic-unused');
INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by,applicability_mode,employment_types)
 VALUES('{ids['probationPolicy']}','{tenant}',1,3,'HR_ONLY',NULL,'2020-01-01','Synthetic fixture has no probation requirement','{ids['checker']}','NO_NEW_HIRES','[]'::jsonb);
INSERT INTO probation_admission(id,tenant_id,employee_id,policy_id,business_date,employment_type,result,actor_user_id,actor_kind)
 VALUES('{ids['admission']}','{tenant}','{ids['employee']}','{ids['probationPolicy']}','2020-01-01','FULL_TIME','NOT_APPLICABLE','{ids['checker']}','LOCAL');
INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,employment_type,notice_period_days,probation_classification)
 VALUES('{ids['employee']}','{tenant}','{ids['user']}','SALARY001','Synthetic','Employee','ACTIVE','2020-01-01','FULL_TIME',0,'NONE');
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['role']}','{tenant}','Synthetic salary correction authority',false);
INSERT INTO user_role(user_id,role_id) VALUES('{ids['user']}','{ids['role']}'),('{ids['checker']}','{ids['role']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['role']}',id FROM permission WHERE resource='payroll' AND action IN ('prepare','generate','salary_payment_refund');
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) SELECT gen_random_uuid(),'{tenant}','{ids['role']}',resource,action,'ALL' FROM permission WHERE resource='payroll' AND action IN ('prepare','generate','salary_payment_refund');
INSERT INTO payroll_cycle(id,tenant_id,name,month,year,status,payment_date) VALUES('{ids['cycle']}','{tenant}','Synthetic corrected salary',12,2026,'PROCESSED','2026-12-17');
INSERT INTO payslip(id,tenant_id,employee_id,payroll_cycle_id,gross_salary,total_deductions,net_salary,status) VALUES('{ids['slip']}','{tenant}','{ids['employee']}','{ids['cycle']}',80,0,80,'GENERATED');
INSERT INTO payslip_statement(tenant_id,payslip_id,statement) VALUES('{tenant}','{ids['slip']}','{{"payables":{{"face_minor":8000}}}}');
INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,submitted_by,approved_by,policy_revision,single_operator,reason,acknowledgement) VALUES('{tenant}','{ids['cycle']}',1,repeat('a',64),repeat('b',64),'APPROVED_LOCKED','{ids['user']}','{ids['user']}','{ids['checker']}',0,false,'Synthetic independent salary review','{{}}');
INSERT INTO payroll_cycle(id,tenant_id,name,month,year,status,payment_date) VALUES('{ids['partialCycle']}','{tenant}','Synthetic corrected November salary',11,2026,'PROCESSED','2026-12-17');
INSERT INTO payslip(id,tenant_id,employee_id,payroll_cycle_id,gross_salary,total_deductions,net_salary,status) VALUES('{ids['partialSlip']}','{tenant}','{ids['employee']}','{ids['partialCycle']}',60,0,60,'GENERATED');
INSERT INTO payslip_statement(tenant_id,payslip_id,statement) VALUES('{tenant}','{ids['partialSlip']}','{{"payables":{{"face_minor":6000}}}}');
INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,submitted_by,approved_by,policy_revision,single_operator,reason,acknowledgement) VALUES('{tenant}','{ids['partialCycle']}',1,repeat('c',64),repeat('d',64),'APPROVED_LOCKED','{ids['user']}','{ids['user']}','{ids['checker']}',0,false,'Synthetic independent salary review','{{}}');
COMMIT;''')
contracts = fixture.workspace / 'hrms-database/provisioning/runtime-grants'
sys.path.insert(0, str(contracts))
from payables_columns import PAYROLL
from bank_columns import BANK_COMPANY_COLUMNS

# The real refund candidate query needs the same employee identity projection
# already required by the production Payroll bank contract.
refund_employee_columns = {'employee_code', 'first_name', 'last_name'}
assert refund_employee_columns <= set(BANK_COMPANY_COLUMNS['hrms_company_payroll']['employee']['select'])

def ident(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'

statements = [f'CREATE ROLE {ident(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
              f'GRANT CONNECT ON DATABASE {ident(receipt["database"])} TO {ident(role)}',
              f'GRANT USAGE ON SCHEMA {ident(schema)} TO {ident(role)}']
for table, operations in sorted(PAYROLL.items()):
    for operation, columns in sorted(operations.items()):
        assert operation in ('select', 'insert', 'update') and columns
        if table == 'employee' and operation == 'select':
            columns = set(columns) | refund_employee_columns
        statements.append(f'GRANT {operation.upper()} ({",".join(ident(column) for column in sorted(columns))}) ON {ident(schema)}.{ident(table)} TO {ident(role)}')
statements.append(f'GRANT EXECUTE ON FUNCTION {ident(schema)}.hrms_payable_balance_v1(uuid,uuid,uuid) TO {ident(role)}')
grants = ';\n'.join(statements) + ';'
fixture.success('BEGIN;' + grants + 'COMMIT;')
assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolinherit AND NOT rolreplication AND NOT rolbypassrls FROM pg_roles WHERE rolname='{role}'") == 't'
record = {**receipt, **ids, 'kind': 'owned-salary-correction-fixture-v1', 'runtimeRole': role,
          'sourceReceipt': str(receipt_path), 'sourceReceiptSha256': hashlib.sha256(receipt_path.read_bytes()).hexdigest(),
          'reviewedSourceReceipt': str(reviewed_source), 'reviewedSourceReceiptSha256': hashlib.sha256(reviewed_source.read_bytes()).hexdigest(),
          'runtimeContractSha256': hashlib.sha256(grants.encode()).hexdigest(), 'sourceHashes': hashes}
(receipt_path.parent / 'salary-runtime-grants.sql').write_text(grants, encoding='utf-8', newline='\n')
output = receipt_path.parent / 'salary-correction-service.json'
output.write_text(json.dumps(record, indent=2), encoding='utf-8')
print('Owned salary correction fixture:', output)
