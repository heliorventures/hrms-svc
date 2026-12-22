// Native financial journal/trigger checks in the root-owned disposable payroll database only.
const fs = require('node:fs');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const assert = require('node:assert/strict');
const manifestPath = process.argv[2];
assert.ok(manifestPath, 'pass the root-owned fixture manifest');
const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8').replace(/^\uFEFF/, ''));
const root = path.resolve(manifest.root);
assert.equal(manifest.kind, 'owned-local-controls-fixture-v1');
assert.match(root.replaceAll('\\', '/'), /^D:\/work\/heliorventures\/\.codex-tmp\/controls-fixture-[a-f0-9]{32}$/i);
assert.equal(path.dirname(path.resolve(manifestPath)), root);
assert.equal(manifest.host, '127.0.0.1');
assert.equal(manifest.user, 'controls_fixture');
assert.ok(Number.isInteger(manifest.port) && manifest.port > 1024 && manifest.port < 65536);
const database = manifest.databases.payroll;
assert.match(database, /^hrms_controls_payroll_[a-f0-9]{12}$/);
const psql = 'C:/Program Files/PostgreSQL/17/bin/psql.exe';
const args = ['-X', '-w', '-q', '-v', 'ON_ERROR_STOP=1', '-h', manifest.host, '-p', String(manifest.port), '-U', manifest.user, '-d', database, '-At'];
function execute(sql) { return spawnSync(psql, args, { input: sql, encoding: 'utf8', windowsHide: true }); }
function success(sql) {
  const result = execute(sql); assert.ifError(result.error); assert.equal(result.status, 0, result.stderr); return result.stdout.trim();
}
assert.equal(success("SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port();"), `${database}|${manifest.user}|127.0.0.1|${manifest.port}`);
assert.equal(success('SELECT 1::numeric(15,4)::text'), '1.0000', 'verify the real database exact-zero-suffix representation');
const schema = `payables_owned_${Date.now()}`;
assert.match(schema, /^payables_owned_\d+$/);
const scoped = sql => `SET search_path=${schema};\n${sql}`;
const tenant = '00000000-0000-0000-0000-000000000100';
const employee = '00000000-0000-0000-0000-000000000200';
const user = '00000000-0000-0000-0000-000000000001';
success(`CREATE SCHEMA ${schema};` + scoped(`CREATE TABLE "user"(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id)); CREATE TABLE employee(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id)); INSERT INTO "user" VALUES('${tenant}','${user}'); INSERT INTO employee VALUES('${tenant}','${employee}');`));
const migration = fs.readFileSync(path.resolve(__dirname, '../../hrms-database/changelog/migrations/0152_payable_liabilities/payable_liabilities.xml'), 'utf8');
success(scoped('CREATE TABLE expense_category(tenant_id uuid,id uuid,is_active boolean); CREATE TABLE expense(tenant_id uuid,id uuid,employee_id uuid,expense_category_id uuid,amount numeric(15,4),approved_amount numeric(15,4),currency text,expense_date date,title text,status text,approved_by uuid,receipt_file_storage_id uuid,travel_request_id uuid,is_deleted boolean,payment_status text,paid_at timestamptz,payment_reference text,updated_at timestamptz);'));
success(scoped('CREATE TABLE payslip(tenant_id uuid,id uuid,employee_id uuid,payroll_cycle_id uuid);CREATE TABLE payslip_statement(tenant_id uuid,payslip_id uuid,statement jsonb);CREATE TABLE payroll_review_state(tenant_id uuid,cycle_id uuid,status text,revision integer DEFAULT 1);CREATE TABLE fnf_settlement(tenant_id uuid,id uuid,net_payable numeric);CREATE TABLE fnf_financial_review(tenant_id uuid,fnf_id uuid,employee_id uuid,finalized_at timestamptz);'));
for (const change of migration.matchAll(/<!\[CDATA\[([^]*?)\]\]>/g)) {
  if (change[1].includes('-- permission-catalogue:')) continue; // Root's complete-catalogue integration owns this separate changeset.
  success(scoped(change[1].replaceAll('${schema}', schema)));
}
function denied(sql, pattern) {
  const result = execute(scoped(`BEGIN;${sql};ROLLBACK;`)); assert.notEqual(result.status, 0, 'financial write unexpectedly succeeded'); assert.match(result.stderr, pattern);
}
function source(id, kind = 'EXPENSE_ACTUAL', amount = 10000, cycle = id) {
  if (kind === 'EXPENSE_ACTUAL') success(scoped(`INSERT INTO expense(tenant_id,id,employee_id,amount,approved_amount,currency,expense_date,title,status,approved_by,is_deleted,payment_status) VALUES('${tenant}','${id}','${employee}',${amount}::numeric/100,${amount}::numeric/100,'INR','2026-12-01','Approved actual receipts','APPROVED','${user}',false,'PENDING_PAYMENT');`));
  if (kind === 'PAYROLL') success(scoped(`INSERT INTO payslip VALUES('${tenant}','${id}','${employee}','${cycle}');INSERT INTO payslip_statement VALUES('${tenant}','${id}','{"payables":{"face_minor":${amount}}}');INSERT INTO payroll_review_state(tenant_id,cycle_id,status) VALUES('${tenant}','${cycle}','APPROVED_LOCKED');`));
  success(scoped(`INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by) VALUES('${id}','${tenant}','${employee}','${kind}','${id}',repeat('a',64),'PAYABLE',${amount},'INR','{}','${user}');`));
}
for (const kind of ['PAYROLL', 'FNF']) denied(`INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by) VALUES(gen_random_uuid(),'${tenant}','${employee}','${kind}',gen_random_uuid(),repeat('a',64),'PAYABLE',10000,'INR','{}','${user}')`, /authoritative approved source/);
const fractionalActual = '00000000-0000-0000-0000-000000000099';
success(scoped(`INSERT INTO expense(tenant_id,id,employee_id,amount,approved_amount,currency,expense_date,title,status,approved_by,is_deleted,payment_status) VALUES('${tenant}','${fractionalActual}','${employee}',1.0001,1.0001,'INR','2026-12-01','Fractional actual must be reviewed','APPROVED','${user}',false,'PENDING_PAYMENT');`));
denied(`INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by) VALUES(gen_random_uuid(),'${tenant}','${employee}','EXPENSE_ACTUAL','${fractionalActual}',repeat('a',64),'PAYABLE',100,'INR','{}','${user}')`, /authoritative approved source/);
function allocation(id, sourceId, ownerKind, amount = 7000, expiry = "NOW()+INTERVAL '24 hours'") {
  return `INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by) VALUES('${id}','${tenant}','${sourceId}','${employee}',repeat('a',64),'${ownerKind}','${id}',1,${amount},'${ownerKind === 'BANK_BATCH' ? 'PAYMENT_HELD' : 'RESERVED'}',${ownerKind === 'BANK_BATCH' ? 'NULL' : expiry},'${user}')`;
}
function balance(id) { return success(scoped(`SELECT outstanding_minor||'|'||available_minor FROM hrms_payable_balance_v1('${tenant}','${employee}','${id}');`)); }
const liability = '00000000-0000-0000-0000-000000000300'; source(liability);
function competing(index) {
  const id = `00000000-0000-0000-0000-00000000040${index}`;
  const kind = ['PAYROLL_DRAFT', 'FNF_DRAFT', 'EXPENSE_DIRECT'][index];
  return new Promise((resolve, reject) => {
    const child = spawn(psql, args, { windowsHide: true }); let stderr = '';
    child.stderr.on('data', b => { stderr += b; }); child.on('error', reject);
    child.on('close', code => resolve({ id, code, stderr })); child.stdin.end(scoped(`BEGIN;${allocation(id, liability, kind)};SELECT pg_sleep(0.05);COMMIT;`));
  });
}
(async () => {
  const races = await Promise.all([competing(0), competing(1), competing(2)]);
  assert.equal(races.filter(x => x.code === 0).length, 1, JSON.stringify(races));
  for (const loser of races.filter(x => x.code !== 0)) assert.match(loser.stderr, /liability over-allocation/);
  assert.equal(balance(liability), '10000|3000');
  const winner = '00000000-0000-0000-0000-000000000450';
  const transferSource = '00000000-0000-0000-0000-000000000451'; source(transferSource);
  success(scoped(allocation(winner, transferSource, 'PAYROLL_DRAFT')));
  const target = '00000000-0000-0000-0000-000000000500'; source(target, 'PAYROLL', 12000, winner);
  const wrongTarget = '00000000-0000-0000-0000-000000000501';source(wrongTarget,'PAYROLL',12000);
  denied(`UPDATE employee_liability_allocation SET state='TRANSFERRED',expires_at=NULL,target_liability_id='${wrongTarget}' WHERE id='${winner}'`, /source owner and reviewed revision/);
  success(scoped(`UPDATE employee_liability_allocation SET state='TRANSFERRED',expires_at=NULL,target_liability_id='${target}' WHERE id='${winner}';`));
  assert.equal(balance(transferSource), '3000|3000');
  denied(`UPDATE employee_liability_allocation SET state='RELEASED',release_reason='worker lease expired',target_liability_id=NULL WHERE id='${winner}'`, /committed source transfer cannot expire or reopen/);
  denied(`UPDATE employee_liability SET amount_minor=12000 WHERE id='${liability}'`, /snapshot is immutable/);
  const expiring = '00000000-0000-0000-0000-000000000600'; source(expiring);
  const expiredAllocation = '00000000-0000-0000-0000-000000000601';
  success(scoped(`${allocation(expiredAllocation, expiring, 'PAYROLL_DRAFT', 10000, "NOW()+INTERVAL '100 milliseconds'")};SELECT pg_sleep(0.15);`));
  assert.equal(balance(expiring), '10000|10000');
  denied(`UPDATE employee_liability_allocation SET state='TRANSFERRED',expires_at=NULL,target_liability_id='${target}' WHERE id='${expiredAllocation}'`, /expired source reservation/);
  const bank = '00000000-0000-0000-0000-000000000700';
  success(scoped(`${allocation(bank, target, 'BANK_BATCH', 10000)};`));
  assert.equal(balance(target), '12000|2000');
  denied(`UPDATE employee_liability_allocation SET state='RELEASED',release_reason='unknown bank outcome' WHERE id='${bank}'`, /check constraint/);
  const payment = '00000000-0000-0000-0000-000000000701'; const settlement = '00000000-0000-0000-0000-000000000702';
  success(scoped(`INSERT INTO employee_liability_payment VALUES('${payment}','${tenant}','BANK:DEBIT','OBSERVED-ITEM-1','CASH','{"statement":"confirmed partial credit"}','${user}',NOW()); INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,actor_id) VALUES('${settlement}','${tenant}','${bank}','${payment}',3000,'${user}');`));
  assert.equal(balance(target), '9000|2000');
  assert.equal(success(scoped(`SELECT state FROM employee_liability_allocation WHERE id='${bank}'`)), 'PAYMENT_HELD');
  success(scoped(`UPDATE employee_liability_allocation SET state='RELEASED',release_reason='confirmed remaining rejection',release_evidence='{"outcome":"REJECTED","evidence":"bank item report"}' WHERE id='${bank}';`));
  assert.equal(balance(target), '9000|9000');
  const reversal = '00000000-0000-0000-0000-000000000703';
  success(scoped(`INSERT INTO employee_liability_payment VALUES('${reversal}','${tenant}','BANK:DEBIT','REFUND-ITEM-1','REVERSAL','{"statement":"confirmed returned cash"}','${user}',NOW()); INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,reverses_settlement_id,actor_id) VALUES('00000000-0000-0000-0000-000000000704','${tenant}','${bank}','${reversal}',-1000,'${settlement}','${user}');`));
  assert.equal(balance(target), '10000|10000');
  denied(`INSERT INTO employee_liability_settlement(id,tenant_id,allocation_id,payment_id,amount_minor,reverses_settlement_id,actor_id) VALUES('00000000-0000-0000-0000-000000000705','${tenant}','${bank}','${reversal}',-3000,'${settlement}','${user}')`, /reversal exceeds/);
  denied(`UPDATE employee_liability_settlement SET amount_minor=0`, /financial evidence is immutable/);
  denied(`INSERT INTO employee_liability_payment VALUES('00000000-0000-0000-0000-000000000706','${tenant}','BANK:DEBIT','OBSERVED-ITEM-1','CASH','{"duplicate":"different command"}','${user}',NOW())`, /unique constraint/);
  denied(`INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by) VALUES('00000000-0000-0000-0000-000000000707','${tenant}','${target}','00000000-0000-0000-0000-000000000999',repeat('a',64),'PAYROLL_DRAFT','${target}',1,1,'RESERVED',NOW()+INTERVAL '1 hour','${user}')`, /ownership/);
  console.log(JSON.stringify({ schema, concurrent_routes: races.map(x => x.code === 0), transfer_nonexpiring: true, partial_cash_and_reversal: true, cash_reference_unique: true, evidence_immutable: true }));
})().catch(error => { console.error(error); process.exitCode = 1; });
