"""Seed only the named empty full-chain bank acceptance schema."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid
from owned_controls_fixture import ControlsFixture

receipt_path = Path(sys.argv[1]).resolve(strict=True)
receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
fixture = ControlsFixture(receipt['sourceManifest'], 'leave')
manifest = json.loads(Path(receipt['sourceManifest']).read_text(encoding='utf-8-sig'))
assert receipt['kind'] == 'owned-controls-fullchain-v1' and receipt['database'] == manifest['databases']['leave']
assert receipt_path.parent.parent == Path(manifest['root']).resolve()
assert receipt.get('domain') == 'leave' and receipt_path.name == 'receipt.json'
assert re.fullmatch(r'fullchain-[a-f0-9]{32}', receipt_path.parent.name)
schema, tenant = receipt['schema'], receipt['tenant']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant and uuid.UUID(tenant).int
assert fixture.success(f"SELECT tenant_id::text FROM {schema}.tenant_email_settings") == tenant
assert receipt['tenantReceipts'] == 312
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == '312'
assert fixture.migration_receipt_digest(schema) == receipt['migrationReceiptSha256']
assert fixture.success(f'SELECT count(*) FROM {schema}.employee') == '0'
assert fixture.success(f'SELECT count(*) FROM {schema}.payroll_cycle') == '0'
ids = {name: str(uuid.uuid4()) for name in ('user', 'checker', 'employee', 'bank', 'cycle', 'slip', 'role')}
sql = f'''BEGIN;SET search_path={schema};
INSERT INTO "user"(id,tenant_id,username,email,password_hash) VALUES
 ('{ids['user']}','{tenant}','bank-fixture-maker','bank-maker@example.invalid','synthetic-unused'),
 ('{ids['checker']}','{tenant}','bank-fixture-checker','bank-checker@example.invalid','synthetic-unused');
INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining)
 VALUES('{ids['employee']}','{tenant}','{ids['user']}','BANK001','Synthetic','Employee','ACTIVE','2026-01-01');
INSERT INTO employee_bank(id,tenant_id,employee_id,account_number,ifsc_code,bank_name,is_primary,is_verified)
 VALUES('{ids['bank']}','{tenant}','{ids['employee']}','001234567890','ABCD0123456','Synthetic Bank',true,true);
INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['role']}','{tenant}','Synthetic bank command authority',false);
INSERT INTO user_role(user_id,role_id) VALUES('{ids['user']}','{ids['role']}');
INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['role']}',id FROM permission WHERE resource='payroll' AND action IN ('bank_prepare','bank_export','bank_reconcile','bank_configure','generate');
INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type)
 SELECT gen_random_uuid(),'{tenant}','{ids['role']}',resource,action,'ALL' FROM permission WHERE resource='payroll' AND action IN ('bank_prepare','bank_export','bank_reconcile','bank_configure','generate');
INSERT INTO payroll_cycle(id,tenant_id,name,month,year,status,payment_date) VALUES('{ids['cycle']}','{tenant}','Synthetic December salary',12,2026,'PROCESSED','2026-12-17');
INSERT INTO payslip(id,tenant_id,employee_id,payroll_cycle_id,gross_salary,total_deductions,net_salary,status)
 VALUES('{ids['slip']}','{tenant}','{ids['employee']}','{ids['cycle']}',100,0,100,'GENERATED');
INSERT INTO payslip_statement(tenant_id,payslip_id,statement) VALUES('{tenant}','{ids['slip']}','{{"payables":{{"face_minor":10000}}}}');
INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,submitted_by,approved_by,policy_revision,single_operator,reason,acknowledgement)
 VALUES('{tenant}','{ids['cycle']}',1,repeat('a',64),repeat('b',64),'APPROVED_LOCKED','{ids['user']}','{ids['user']}','{ids['checker']}',0,false,'Synthetic reviewed payroll arrangement','{{}}');
INSERT INTO kabipay_ops.tenant_subscription(id,tenant_id,module_id,status)
 SELECT gen_random_uuid(),'{tenant}',id,'ACTIVE' FROM kabipay_ops.module ON CONFLICT(tenant_id,module_id) DO NOTHING;
COMMIT;'''
fixture.success(sql)
record = {**receipt, **ids, 'kind': 'owned-bank-command-fixture-v1',
          'sourceReceipt': str(receipt_path),
          'sourceReceiptSha256': hashlib.sha256(receipt_path.read_bytes()).hexdigest()}
output = receipt_path.parent / 'bank-service.json'
output.write_text(json.dumps(record, indent=2), encoding='utf-8')
print('Synthetic bank command fixture ready:', output)
