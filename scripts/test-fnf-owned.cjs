// Explicitly owned loopback fixture only. No process environment or external URL.
const fs=require('node:fs');
const path=require('node:path');
const assert=require('node:assert/strict');
const {spawnSync}=require('node:child_process');
const manifestPath=path.resolve(process.argv[2]);
const manifest=JSON.parse(fs.readFileSync(manifestPath,'utf8').replace(/^\uFEFF/,''));
const root=path.resolve(manifest.root);
assert.equal(manifest.kind,'owned-local-controls-fixture-v1');
assert.match(root.replaceAll('\\','/'),/^D:\/work\/heliorventures\/\.codex-tmp\/controls-fixture-[a-f0-9]{32}$/i);
assert.equal(path.dirname(manifestPath),root);assert.equal(manifest.host,'127.0.0.1');assert.equal(manifest.user,'controls_fixture');
assert.ok(Number.isInteger(manifest.port)&&manifest.port>1024&&manifest.port<65536);
const database=manifest.databases.payroll;assert.match(database,/^hrms_controls_payroll_[a-f0-9]{12}$/);
const args=['-X','-w','-q','-v','ON_ERROR_STOP=1','-h',manifest.host,'-p',String(manifest.port),'-U',manifest.user,'-d',database,'-At'];
const execute=sql=>spawnSync('C:/Program Files/PostgreSQL/17/bin/psql.exe',args,{input:sql,encoding:'utf8',windowsHide:true});
function success(sql){const result=execute(sql);assert.ifError(result.error);assert.equal(result.status,0,result.stderr);return result.stdout.trim();}
assert.equal(success("SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port();"),`${database}|${manifest.user}|127.0.0.1|${manifest.port}`);
const schema=`fnf_owned_${Date.now()}`;assert.match(schema,/^fnf_owned_\d+$/);
const scoped=sql=>`SET search_path=${schema};\n${sql}`;
function denied(sql,reason){const result=execute(scoped(`BEGIN;${sql};ROLLBACK;`));assert.notEqual(result.status,0,'financial write unexpectedly succeeded');assert.match(result.stderr,reason);}
const id=n=>`00000000-0000-0000-0000-${String(n).padStart(12,'0')}`;
const tenant=id(100),employee=id(200),maker=id(1),checker=id(2),fnf=id(300),balance=id(400),valuation=id(500),approval=id(600),hold=id(700);
success(`CREATE SCHEMA ${schema};`+scoped(`
CREATE TABLE "user"(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id));
CREATE TABLE employee(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id));
CREATE TABLE fnf_settlement(tenant_id uuid,id uuid,net_payable numeric,PRIMARY KEY(tenant_id,id));
CREATE TABLE fnf_financial_review(tenant_id uuid,fnf_id uuid,employee_id uuid,revision bigint,input_hash text,finalized_at timestamptz,snapshot jsonb);
CREATE TABLE employee_liability(tenant_id uuid,id uuid,employee_id uuid,source_id uuid,source_kind text,source_version text,direction text,amount_minor bigint,currency text,status text,evidence jsonb,PRIMARY KEY(tenant_id,id));
CREATE TABLE employee_liability_allocation(tenant_id uuid,liability_id uuid,source_version text,owner_kind text,owner_id uuid,owner_revision integer,state text,expires_at timestamptz,amount_minor bigint);
CREATE TABLE leave_balance(tenant_id uuid,id uuid,employee_id uuid,leave_type_id uuid,year integer,entitled_days numeric,used_days numeric,pending_days numeric,carried_forward_days numeric,balance_days numeric,PRIMARY KEY(tenant_id,id));
CREATE TABLE fnf_payout_source(id uuid,tenant_id uuid,fnf_id uuid,source_kind text,source_id uuid,amount numeric,already_paid numeric,other_recovery numeric,eligible_for_loan boolean,approval_reference text);
INSERT INTO "user" VALUES('${tenant}','${maker}'),('${tenant}','${checker}');
INSERT INTO employee VALUES('${tenant}','${employee}');INSERT INTO fnf_settlement(tenant_id,id) VALUES('${tenant}','${fnf}');
INSERT INTO leave_balance VALUES('${tenant}','${balance}','${employee}','${id(401)}',2026,10,1,1,0,8);
`));
const migration=fs.readFileSync(path.resolve(__dirname,'../../hrms-database/changelog/migrations/0153_fnf_statement/fnf_statement.xml'),'utf8');
for(const change of migration.matchAll(/<!\[CDATA\[([^]*?)\]\]>/g)){
 if(change[1].includes('-- permission-catalogue:'))continue;
 success(scoped(change[1].replaceAll('${schema}',schema)));
}
success(scoped(`INSERT INTO fnf_policy_version(tenant_id,revision,effective_from,definition,policy_reference,legal_reference,reason,actor_id) VALUES('${tenant}',1,'2026-01-01','{}','Company policy reviewed','Independent legal review','Configured financial policy','${maker}');
INSERT INTO fnf_valuation_identity(tenant_id,id,employee_id,separation_id,kind,source_key,created_by) VALUES('${tenant}','${id(501)}','${employee}','${id(301)}','LEAVE_ENCASHMENT','LEAVE:${id(401)}','${maker}');
INSERT INTO fnf_valuation(tenant_id,id,employee_id,separation_id,identity_id,revision,kind,policy_revision,basis_date,currency,source_version,gross_minor,taxable_minor,exempt_minor,withholding_minor,already_paid_minor,other_setoff,loan_setoff,basis,tax_evidence,reason,created_by) VALUES('${tenant}','${valuation}','${employee}','${id(301)}','${id(501)}',1,'LEAVE_ENCASHMENT',1,'2026-12-17','INR',repeat('a',64),1000,1000,0,0,0,true,true,'{"balance_id":"${balance}","half_days":14}','{"reviewed":true,"assessment_reference":"Actual evidenced withholding review"}','Actual approved leave valuation','${maker}');`));
const approvalSql=(reviewer,approvalId)=>`INSERT INTO fnf_valuation_approval(tenant_id,id,valuation_id,decision,source_version,reason,evidence,reviewed_by) VALUES('${tenant}','${approvalId}','${valuation}','APPROVED',repeat('a',64),'Independent source approval','{"reference":"reviewed exact source and tax"}','${reviewer}')`;
denied(approvalSql(maker,id(601)),/independent/);
success(scoped(approvalSql(checker,approval)));
success(scoped(`CREATE TRIGGER guard_employee_liability_insert BEFORE INSERT ON employee_liability FOR EACH ROW EXECUTE FUNCTION guard_employee_liability_insert_v1();`));
const valuationLiability=face=>`INSERT INTO employee_liability(tenant_id,id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,status,evidence) VALUES('${tenant}','${id(801)}','${employee}','FNF_VALUATION','${valuation}',repeat('a',64),'PAYABLE',${face},'INR','APPROVED','{}')`;
denied(valuationLiability(999),/authoritative approved source/);
success(scoped(valuationLiability(1000)));
denied(`INSERT INTO employee_liability(tenant_id,id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,status,evidence) VALUES('${tenant}','${id(802)}','${employee}','FNF','${fnf}',repeat('b',64),'PAYABLE',1000,'INR','APPROVED','{}')`,/authoritative approved source/);
denied(`UPDATE fnf_valuation_approval SET reason='replace historical evidence' WHERE tenant_id='${tenant}'`,/immutable/);
success(scoped(`INSERT INTO fnf_review_stage(tenant_id,fnf_id,employee_id,separation_id,revision,fingerprint,status,prepared_by,reason) VALUES('${tenant}','${fnf}','${employee}','${id(301)}',1,repeat('b',64),'PREPARED','${maker}','Prepared exact valuation');`));
denied(`INSERT INTO fnf_payout_source(id,tenant_id,fnf_id,source_kind,source_id,amount,already_paid,other_recovery,eligible_for_loan,approval_reference) VALUES('${id(800)}','${tenant}','${fnf}','BONUS','${id(999)}',1000,0,0,true,'invented approval reference')`,/authoritative/);
success(scoped(`INSERT INTO leave_encashment_reservation(tenant_id,id,balance_id,valuation_id,fnf_id,owner_revision,days,source_version,state,expires_at,created_by,updated_by,reason) VALUES('${tenant}','${hold}','${balance}','${valuation}','${fnf}',1,7,repeat('a',64),'RESERVED',NOW()+INTERVAL '24 hours','${maker}','${maker}','Exact approved leave source hold');`));
denied(`UPDATE leave_balance SET pending_days=3,balance_days=6 WHERE tenant_id='${tenant}' AND id='${balance}'`,/encashment reservation/);
denied(`INSERT INTO leave_encashment_debit(tenant_id,id,reservation_id,balance_id,valuation_id,fnf_id,days,snapshot,actor_id) VALUES('${tenant}','${id(701)}','${hold}','${balance}','${valuation}','${fnf}',7,'{}','${maker}')`,/approved financial revision/);
denied(`UPDATE leave_balance SET encashed_days=1,balance_days=7 WHERE tenant_id='${tenant}' AND id='${balance}'`,/debit evidence/);
console.log(JSON.stringify({schema,independent_valuation:true,fabricated_source_denied:true,leave_hold_exclusive:true,encashment_evidence_required:true}));
