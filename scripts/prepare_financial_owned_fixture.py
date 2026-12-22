"""Receipt-bound, synthetic financial command seed and exact runtime column grants.

The baseline below follows Loans repository/lifecycle/posting/exit source and
Payroll ORM projections. Supplements are the reviewed production contracts.
No environment URL, reflected grant set, wildcard or application role inference.
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import uuid

from owned_controls_fixture import ControlsFixture

source = Path(sys.argv[1]).resolve(strict=True)
if '--refresh' in sys.argv:
    from refresh_financial_owned_fixture import refresh
    refresh(source, Path(sys.argv[sys.argv.index('--refresh') + 1]).resolve(strict=True), baseline='--baseline' in sys.argv, loan_exit_guard='--loan-exit-guard' in sys.argv, outbox_sequence='--outbox-sequence' in sys.argv, organization='--organization' in sys.argv)
    raise SystemExit(0)
record = json.loads(source.read_text(encoding='utf-8'))
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
fixture = ControlsFixture(record['sourceManifest'], 'payroll')
assert record['kind'] == 'owned-controls-fullchain-v1'
assert source.parent.parent == Path(manifest['root']).resolve()
assert record['database'] == manifest['databases']['payroll']
schema, tenant = record['schema'], record['tenant']
assert re.fullmatch(r'financial_chain_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant and uuid.UUID(tenant).int != 0
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f'SELECT count(*) FROM {schema}.employee') == '0'
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(record['tenantReceipts'])
role = 'financial_native_' + source.parent.name.removeprefix('financial-fullchain-')[:16]
assert re.fullmatch(r'financial_native_[a-f0-9]{16}', role)
assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'

contracts_path = fixture.workspace / 'hrms-database/provisioning/runtime-grants'
sys.path.insert(0, str(contracts_path))
from policy import REQUIRED_COMPANY_COLUMNS, REQUIRED_COMPANY_SEQUENCES, BUSINESS_COMPANY_COLUMNS
from fnf_columns import FNF_COMPANY_COLUMNS
import payroll_authority
import monthly_input_authority

def identifier(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'

rights = {}
def add(table, operation, columns):
    target = rights.setdefault(table, {})
    if columns is True:
        assert operation == 'delete'
        target[operation] = True
    else:
        target.setdefault(operation, set()).update(columns.split() if isinstance(columns, str) else columns)

for contract in [REQUIRED_COMPANY_COLUMNS, BUSINESS_COMPANY_COLUMNS, FNF_COMPANY_COLUMNS]:
    for table, operations in contract['hrms_company_payroll'].items():
        for operation, columns in operations.items():
            add(table, operation, columns)

# Whole-row ORM projections used by repository::policy/account/terms and Payroll.
selects = {
    'loan_policy_version': 'id tenant_id policy_key version status currency minor_units effective_from effective_to rules calculator_version approved_by created_at',
    'loan_account': 'id tenant_id employee_id request_id loan_number approved_principal currency minor_units state funding_state current_terms_id accrued_through rounding_carry version created_at',
    'loan_terms_version': 'id tenant_id loan_id policy_version_id version effective_from terms approved_by agreement_evidence created_at',
    'loan_schedule_version': 'id tenant_id loan_id terms_version_id version effective_from monthly_amount recovery_mode reason actor_id created_at first_due_date',
    'loan_schedule_item': 'id tenant_id loan_id schedule_version_id due_date principal interest total created_at',
    'loan_period_override': 'id tenant_id loan_id period_start action amount accrual_treatment reason actor_id version created_at',
    'loan_disbursement': 'id tenant_id loan_id amount value_date method external_reference evidence actor_id version created_at',
    'loan_receipt': 'id tenant_id loan_id amount value_date method external_reference evidence actor_id version created_at',
    'loan_posting': 'id tenant_id loan_id kind source_kind source_id source_revision value_date amount principal_delta interest_delta terms_version_id reversal_of calculation_evidence actor_id actor_principal_id created_at',
    'loan_ledger_entry': 'id tenant_id loan_id posting_id sequence principal_delta interest_delta created_at',
    'loan_allocation': 'id tenant_id loan_id posting_id principal interest direction created_at',
    'loan_employee_state': 'id tenant_id employee_id revision created_at',
    'loan_command_receipt': 'id tenant_id actor_id idempotency_key command payload_hash result created_at',
    'loan_audit_event': 'id tenant_id loan_id employee_id actor_id actor_principal_id action before_version after_version reason references created_at',
    'loan_internal_outbox': 'id tenant_id employee_id event_type aggregate_revision payload available_at attempts delivered_at created_at',
    'loan_exit_review': 'id tenant_id separation_id employee_id actor_id separation_fingerprint last_working_date settlement_date employee_revision quote_fingerprint preview decision decision_hash created_at',
    'loan_exit_arrangement': 'id tenant_id loan_id employee_id separation_id origin_kind origin_id last_working_date settlement_date decision decision_hash actor_id created_at',
    'employee': 'id tenant_id user_id department_id designation_id cost_center_id location_id reporting_manager_id employee_code first_name last_name date_of_birth gender marital_status blood_group nationality employment_type status date_of_joining probation_end_date notice_period_days emergency_contact_name emergency_contact_phone emergency_contact_relation personal_phone current_address permanent_address uan_number esic_number is_deleted deleted_at deleted_by created_at updated_at',
    'payroll_cycle': 'id tenant_id name month year status payment_date processed_by processed_by_principal_id processed_at created_at updated_at',
    'payslip': 'id tenant_id employee_id payroll_cycle_id gross_salary total_deductions net_salary pf_employee pf_employer esi_employee esi_employer tds_amount professional_tax uan_number esic_number status generated_at created_at updated_at',
    'payslip_component': 'id tenant_id payslip_id salary_component_id amount component_type created_at updated_at',
    'salary_component': 'id tenant_id name code type is_taxable is_fixed is_active formula_expression show_on_payslip created_at updated_at',
    'payroll_period_input': 'id tenant_id employee_id year month input ready source_ref revision updated_by updated_by_principal_id created_at updated_at',
    'payslip_statement': 'payslip_id tenant_id statement period_input_id period_input_revision created_at',
    'payroll_draft_calculation': 'tenant_id cycle_id revision fingerprint snapshot calculated_by calculated_by_principal_id calculated_at finalized_at finalized_by finalized_by_principal_id acknowledgement',
    'payslip_loan_snapshot': 'payslip_id tenant_id employee_id cycle_id source_revision value_date currency recovery_total snapshot created_at',
    'leave_type': 'id tenant_id name code is_paid carry_forward max_carry_forward_days sandwich_rule half_day_allowed requires_document is_deleted deleted_at deleted_by created_at updated_at',
    'leave_request': 'id tenant_id employee_id leave_type_id from_date to_date days_requested is_half_day half_day_session status reason rejection_reason supporting_document_reference supporting_document_file_storage_id approved_by workflow_instance_id uses_comp_off applied_at is_deleted deleted_at deleted_by created_at updated_at',
    'leave_working_date_snapshot': 'leave_request_id tenant_id employee_id from_date to_date requested_days date_units calendar_provenance created_at',
    'holiday_calendar': 'id tenant_id location_id name year created_at updated_at',
    'holiday': 'id calendar_id holiday_date name type created_at updated_at',
    'loan_reconciliation_status': 'id tenant_id last_run_id blocked checked_at',
    'loan_reconciliation_run': 'id tenant_id loan_id employee_id account_version checked_at trigger_kind initiated_by fingerprint report employee_revision',
    'loan_reconciliation_attempt': 'tenant_id loan_id resolved_at state',
    'payroll_arrear': 'id tenant_id employee_id amount reason status applied_payroll_cycle_id created_at updated_at',
    'payroll_unpaid_leave_allocation': 'leave_request_id tenant_id employee_id from_date to_date approved_days date_units created_at',
    'loan_unapplied_credit': 'tenant_id loan_id remaining_amount',
}
for table, columns in selects.items():
    add(table, 'select', columns)
# These append projections are the exact SQL INSERT lists, never update grants.
inserts = {
    'loan_policy_version': 'id tenant_id policy_key version status currency minor_units effective_from effective_to rules calculator_version approved_by',
    'loan_account': 'id tenant_id employee_id request_id loan_number approved_principal currency minor_units state funding_state current_terms_id rounding_carry version',
    'loan_terms_version': 'id tenant_id loan_id policy_version_id version effective_from terms approved_by agreement_evidence',
    'loan_schedule_version': 'id tenant_id loan_id terms_version_id version effective_from monthly_amount recovery_mode reason actor_id first_due_date',
    'loan_schedule_item': 'id tenant_id loan_id schedule_version_id due_date principal interest total',
    'loan_disbursement': 'id tenant_id loan_id amount value_date method external_reference evidence actor_id version',
    'loan_posting': 'id tenant_id loan_id kind source_kind source_id source_revision value_date amount principal_delta interest_delta terms_version_id reversal_of calculation_evidence actor_id actor_principal_id',
    'loan_ledger_entry': 'id tenant_id loan_id posting_id sequence principal_delta interest_delta',
    'loan_allocation': 'id tenant_id loan_id posting_id principal interest direction',
    'loan_employee_state': 'id tenant_id employee_id revision',
    'loan_command_receipt': 'id tenant_id actor_id idempotency_key command payload_hash result',
    'loan_audit_event': 'id tenant_id loan_id employee_id actor_id actor_principal_id action before_version after_version reason references',
    'loan_internal_outbox': 'id tenant_id employee_id event_type aggregate_revision payload available_at attempts',
    'loan_exit_arrangement': 'id tenant_id loan_id employee_id separation_id origin_kind origin_id last_working_date settlement_date decision decision_hash actor_id',
    'payslip': selects['payslip'], 'payslip_component': selects['payslip_component'],
    'payslip_statement': selects['payslip_statement'], 'payslip_loan_snapshot': selects['payslip_loan_snapshot'],
    'payroll_draft_calculation': 'tenant_id cycle_id revision fingerprint snapshot calculated_by calculated_by_principal_id',
}
for table, columns in inserts.items():
    add(table, 'insert', columns)
for table, columns in {
    'loan_account': 'id version state funding_state accrued_through rounding_carry',
    'loan_employee_state': 'revision', 'loan_request': 'id',
    'payroll_cycle': 'id status processed_by processed_by_principal_id processed_at updated_at',
    'payroll_draft_calculation': 'revision fingerprint snapshot calculated_by calculated_by_principal_id calculated_at finalized_at finalized_by finalized_by_principal_id acknowledgement',
    'leave_request': 'id',
}.items():
    add(table, 'update', columns)

statements = [f'CREATE ROLE {identifier(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
              f'GRANT CONNECT ON DATABASE {identifier(record["database"])} TO {identifier(role)}',
              f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {identifier(role)}']
for table, operations in sorted(rights.items()):
    assert fixture.success(f"SELECT to_regclass('{schema}.{table}') IS NOT NULL") == 't'
    for operation, columns in sorted(operations.items()):
        assert operation in ('select', 'insert', 'update', 'delete') and columns
        projection = '' if columns is True else ' (' + ','.join(identifier(c) for c in sorted(columns)) + ')'
        statements.append(f'GRANT {operation.upper()}{projection} ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')
for sequence in REQUIRED_COMPANY_SEQUENCES.get('hrms_company_payroll', []):
    assert sequence == 'company_event_outbox_source_position_seq'
    statements.append(f'GRANT USAGE ON SEQUENCE {identifier(schema)}.{identifier(sequence)} TO {identifier(role)}')

# The real fixed algorithms, with an explicit native-only database/tenant binding.
# The membership-free NOLOGIN owner receives the reviewed input lock/read graph;
# the runtime receives only EXECUTE and cannot read hidden fingerprint inputs.
owner = role.replace('native', 'owner')
target = dict(systemId='1', database='company_financial_fixture', schema='tenant_financial_fixture', tenantId=tenant, owner='company_financial_fixture_owner', sourceOwner='controls_fixture')
bodies = (*payroll_authority._bodies(target), monthly_input_authority.body(target))
old = f"IF pg_catalog.current_database() <> 'company_financial_fixture' OR p_tenant IS DISTINCT FROM '{tenant}'::uuid THEN"
new = f"IF pg_catalog.current_database() <> '{record['database']}' OR p_tenant IS DISTINCT FROM '{tenant}'::uuid THEN"
statements += [f'CREATE ROLE {identifier(owner)} NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS', f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {identifier(owner)}']
for table in payroll_authority.LOCK_TABLES:
    statements.append(f'GRANT UPDATE ON {identifier(schema)}.{identifier(table)} TO {identifier(owner)}')
    if table != 'payroll_draft_calculation':
        statements.append(f'GRANT SELECT ON {identifier(schema)}.{identifier(table)} TO {identifier(owner)}')
for name, body in zip((*payroll_authority.FUNCTIONS, monthly_input_authority.NAME), bodies):
    assert body.count(old) == 1
    body = body.replace(old, new).replace('"tenant_financial_fixture".', identifier(schema) + '.')
    result, volatility = ('text', 'STABLE') if name == payroll_authority.FUNCTIONS[1] else ('void', 'VOLATILE')
    statements.extend([f'CREATE FUNCTION {identifier(schema)}.{name}(p_tenant uuid) RETURNS {result} LANGUAGE plpgsql {volatility} SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $financial_body${body}$financial_body$', f'ALTER FUNCTION {identifier(schema)}.{name}(uuid) OWNER TO {identifier(owner)}', f'REVOKE ALL ON FUNCTION {identifier(schema)}.{name}(uuid) FROM PUBLIC', f'GRANT EXECUTE ON FUNCTION {identifier(schema)}.{name}(uuid) TO {identifier(role)}'])
statements.append(f'GRANT EXECUTE ON FUNCTION {identifier(schema)}.hrms_payable_balance_v1(uuid,uuid,uuid) TO {identifier(role)}')
assert fixture.success(f"SELECT NOT prosecdef FROM pg_proc WHERE oid='{schema}.hrms_payable_balance_v1(uuid,uuid,uuid)'::regprocedure") == 't'
sql = ';\n'.join(statements) + ';'
(source.parent / 'financial-runtime-grants.sql').write_text(sql, encoding='utf-8')
if '--apply' not in sys.argv:
    print('Reviewable exact synthetic grants prepared:', source.parent / 'financial-runtime-grants.sql')
    raise SystemExit(0)
fixture.success('BEGIN;' + sql + 'COMMIT;')
assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit FROM pg_roles WHERE rolname='{role}'") == 't'
assert fixture.success(f"SELECT NOT rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls FROM pg_roles WHERE rolname='{owner}'") == 't'
assert fixture.success(f"SELECT NOT EXISTS(SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid IN(m.roleid,m.member) WHERE r.rolname IN ('{owner}','{role}'))") == 't'
assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_table_privilege('{role}','{schema}.loan_audit_event','DELETE') AND NOT has_table_privilege('{role}','{schema}.fnf_statement','DELETE')") == 't'
for name in (*payroll_authority.FUNCTIONS, monthly_input_authority.NAME):
    assert fixture.success(f"SELECT pg_get_userbyid(p.proowner)='{owner}' AND p.prosecdef AND NOT EXISTS(SELECT 1 FROM aclexplode(coalesce(p.proacl,acldefault('f',p.proowner))) a WHERE a.grantee=0 AND a.privilege_type='EXECUTE') FROM pg_proc p WHERE p.oid='{schema}.{name}(uuid)'::regprocedure") == 't'
runtime_args = fixture.args.copy()
runtime_args[runtime_args.index('-U') + 1] = role
def runtime_denied(statement, expected):
    result = subprocess.run(runtime_args, input=f'SET search_path={schema};'+statement, capture_output=True, text=True, check=False)
    assert result.returncode != 0 and expected in result.stderr, result.stderr
runtime_denied(f'SET ROLE {identifier(owner)};', 'permission denied to set role')
runtime_denied(f"SELECT {schema}.hrms_payroll_input_fingerprint_v1('{uuid.uuid4()}');", 'PAYROLL_AUTHORITY_TENANT_MISMATCH')

ids = {name: str(uuid.uuid4()) for name in ('user', 'manager', 'checker', 'employee', 'workflow', 'step', 'leaveType', 'role', 'probationPolicy', 'admission')}
if '--checker-uuid' in sys.argv:
    checker_uuid = sys.argv[sys.argv.index('--checker-uuid') + 1]
    assert str(uuid.UUID(checker_uuid)) == checker_uuid and uuid.UUID(checker_uuid).int != 0
    assert checker_uuid not in ids.values(), 'collision applies across source/target actor kinds, never two local fixture accounts'
    ids['checker'] = checker_uuid
admission_seed = ''
classification_column, classification_value = '', ''
if fixture.success(f"SELECT to_regclass('{schema}.probation_admission') IS NOT NULL") == 't':
    assert fixture.success(f'SELECT count(*) FROM {schema}.probation_policy_version') == '0'
    admission_seed = f'''
INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by,applicability_mode,employment_types)
 VALUES('{ids['probationPolicy']}','{tenant}',1,3,'HR_ONLY',NULL,'2020-01-01','Synthetic financial fixture has no probation requirement','{ids['manager']}','NO_NEW_HIRES','[]'::jsonb);
INSERT INTO probation_admission(id,tenant_id,employee_id,policy_id,business_date,employment_type,result,actor_user_id,actor_kind)
 VALUES('{ids['admission']}','{tenant}','{ids['employee']}','{ids['probationPolicy']}','2020-01-01','FULL_TIME','NOT_APPLICABLE','{ids['manager']}','LOCAL');
'''
    classification_column, classification_value = ',probation_classification', ",'NONE'"
seed = f'''BEGIN; SET search_path={schema};
INSERT INTO "user"(id,tenant_id,username,email,password_hash) VALUES
 ('{ids['user']}','{tenant}','financial-employee','financial-employee@example.invalid','synthetic-unused'),
 ('{ids['manager']}','{tenant}','financial-maker','financial-maker@example.invalid','synthetic-unused'),
 ('{ids['checker']}','{tenant}','financial-checker','financial-checker@example.invalid','synthetic-unused');
{admission_seed}
INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining,employment_type,notice_period_days{classification_column})
 VALUES('{ids['employee']}','{tenant}','{ids['user']}','FINANCIAL001','Synthetic','Employee','ACTIVE','2020-01-01','FULL_TIME',0{classification_value});
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['role']}','{tenant}','Explicit synthetic financial authority',false);
INSERT INTO user_role(user_id,role_id) VALUES('{ids['user']}','{ids['role']}'),('{ids['manager']}','{ids['role']}'),('{ids['checker']}','{ids['role']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['role']}',id FROM permission WHERE (resource='payroll' AND action IN ('prepare','submit','approve','generate','review_configure','fnf_prepare','fnf_approve','fnf_recovery','fnf_configure')) OR resource='loan';
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) SELECT gen_random_uuid(),'{tenant}','{ids['role']}',resource,action,'ALL' FROM permission WHERE (resource='payroll' AND action IN ('prepare','submit','approve','generate','review_configure','fnf_prepare','fnf_approve','fnf_recovery','fnf_configure')) OR resource='loan';
INSERT INTO workflow(id,tenant_id,name,entity_type,is_active) VALUES('{ids['workflow']}','{tenant}','Financial acceptance','LOAN_REQUEST',true);
INSERT INTO workflow_step(id,tenant_id,workflow_id,sequence_order,step_name,approver_type,approver_permission,can_skip) VALUES('{ids['step']}','{tenant}','{ids['workflow']}',1,'Independent loan approval','PERMISSION','loan:approve',false);
INSERT INTO salary_component(id,tenant_id,name,code,type,is_active,is_taxable,is_fixed) VALUES(gen_random_uuid(),'{tenant}','Basic','BASIC','EARNING',true,true,true);
INSERT INTO salary_component(id,tenant_id,name,code,type,is_active,is_taxable,is_fixed) SELECT gen_random_uuid(),'{tenant}',name,code,'EARNING',true,true,false FROM (VALUES('Statutory Bonus','STATUTORY_BONUS'),('Performance Bonus','PERFORMANCE_BONUS'),('Incentives','INCENTIVE')) c(name,code) ON CONFLICT(tenant_id,code) DO NOTHING;
INSERT INTO leave_type(id,tenant_id,name,code,is_paid,carry_forward,max_carry_forward_days,half_day_allowed) VALUES('{ids['leaveType']}','{tenant}','Synthetic earned leave','FIN_EL',true,false,0,true);
INSERT INTO leave_balance(id,tenant_id,employee_id,leave_type_id,year,entitled_days,used_days,pending_days,carried_forward_days,balance_days) VALUES(gen_random_uuid(),'{tenant}','{ids['employee']}','{ids['leaveType']}',2026,10,0,0,0,10);
COMMIT;'''
fixture.success(seed)
record.update(ids)
record.update(kind='owned-financial-command-fixture-v1',runtimeRole=role,
              migrationReceiptSha256=fixture.migration_receipt_digest(schema),
              runtimeContractSha256=hashlib.sha256(sql.encode()).hexdigest())
output = source.parent / 'financial-service.json'
output.write_text(json.dumps(record, indent=2), encoding='utf-8')
print('Exact owned financial fixture ready:', output)
