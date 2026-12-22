"""Frozen-bank storage checks; full application service acceptance is separate."""
import sys
from owned_controls_fixture import ControlsFixture


fixture = ControlsFixture(sys.argv[1], 'payroll')
schema = fixture.schema('bank_batches_owned')
scoped = lambda sql: f'SET search_path={schema};\n{sql}'
tenant = '00000000-0000-0000-0000-000000000100'
employee = '00000000-0000-0000-0000-000000000200'
user = '00000000-0000-0000-0000-000000000001'
template = '00000000-0000-0000-0000-000000000300'
batch = '00000000-0000-0000-0000-000000000400'
liability = '00000000-0000-0000-0000-000000000500'
allocation = '00000000-0000-0000-0000-000000000600'
item = '00000000-0000-0000-0000-000000000700'
fixture.success(scoped(f'''CREATE TABLE "user"(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id));
CREATE TABLE employee(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id));
INSERT INTO "user" VALUES('{tenant}','{user}'); INSERT INTO employee VALUES('{tenant}','{employee}');'''))
fixture.sql_migration('hrms-database/changelog/migrations/0152_payable_liabilities/payable_liabilities.xml', schema, '0152-001-exclusive-employee-liabilities')
fixture.sql_migration('hrms-database/changelog/migrations/0148_bank_payment_batches/bank_payment_batches.xml', schema, '0148-001-frozen-bank-csv-batches')
fixture.success(scoped(f'''
INSERT INTO bank_file_template(tenant_id,id,code,created_by) VALUES('{tenant}','{template}','BANK_CSV','{user}');
INSERT INTO bank_file_template_version VALUES('{tenant}','{template}',1,'Bank preparation',true,'{{}}','Reviewed CSV mapping',gen_random_uuid(),repeat('a',64),'{user}',now());
INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by)
VALUES('{liability}','{tenant}','{employee}','PAYROLL','{liability}',repeat('a',64),'PAYABLE',10000,'INR','{{}}','{user}');
BEGIN;
INSERT INTO bank_payment_batch(tenant_id,id,month,year,value_date,template_id,template_revision,template_snapshot,reason,csv_content,checksum,control_count,total_minor,request_id,payload_hash,created_by)
VALUES('{tenant}','{batch}',12,2026,'2026-12-31','{template}',1,'{{}}','Reviewed salary file','sample file',encode(sha256(convert_to('sample file','UTF8')),'hex'),1,10000,gen_random_uuid(),repeat('b',64),'{user}');
INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,owner_kind,owner_id,owner_revision,amount_minor,state,created_by)
VALUES('{allocation}','{tenant}','{liability}','{employee}',repeat('a',64),'BANK_BATCH','{batch}',1,10000,'PAYMENT_HELD','{user}');
INSERT INTO bank_payment_item VALUES('{tenant}','{item}','{batch}','{employee}','{allocation}','{liability}',10000,'{{"accountNumber":"001234567890"}}');
COMMIT;'''))


def denied(sql, message):
    result = fixture.execute(scoped('BEGIN;' + sql + ';COMMIT;'))
    assert result.returncode != 0, 'Unsafe frozen-bank change unexpectedly succeeded'
    assert message in result.stderr, result.stderr


denied(f"UPDATE bank_payment_item SET beneficiary_snapshot='{{\"accountNumber\":\"999999999999\"}}' WHERE id='{item}'", 'immutable')
denied(f"UPDATE bank_file_template_version SET name='changed' WHERE template_id='{template}'", 'immutable')
denied(f"UPDATE bank_payment_batch SET total_minor=5000 WHERE id='{batch}'", 'immutable')
denied(f"DELETE FROM bank_payment_item WHERE id='{item}'", 'immutable')
denied(f"UPDATE bank_payment_batch SET status='EXPORTED' WHERE id='{batch}'", 'export evidence')
fixture.success(scoped(f'''BEGIN; INSERT INTO bank_payment_event(tenant_id,id,batch_id,request_id,payload_hash,kind,actor_id,reason,evidence)
VALUES('{tenant}',gen_random_uuid(),'{batch}',gen_random_uuid(),repeat('c',64),'EXPORT','{user}','Downloaded frozen file',jsonb_build_object('checksum',encode(sha256(convert_to('sample file','UTF8')),'hex')));
UPDATE bank_payment_batch SET status='EXPORTED',exported_at=now() WHERE id='{batch}'; COMMIT;'''))
denied(f"UPDATE bank_payment_batch SET status='PREPARED' WHERE id='{batch}'", 'transition')
denied("DELETE FROM bank_payment_event", 'immutable')
assert fixture.success(scoped(f"SELECT available_minor FROM hrms_payable_balance_v1('{tenant}','{employee}','{liability}')")) == '0'
print('Actual bank migration guards passed: frozen beneficiary/template/control totals, audited export, monotonic status and immutable history. Export retains the payment hold.')
print('Owned fixture retained:', schema)
