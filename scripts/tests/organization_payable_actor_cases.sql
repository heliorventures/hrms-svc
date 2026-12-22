-- Run only inside the parent-reserved actual Liquibase fullchain fixture.
-- Psql bindings: schema, tenant, employee, local_user, expense, principal,
-- foreign_tenant_principal, liability, allocation, payment, settlement, command.
-- All setup and assertions roll back; a restricted actual runtime login is required.
BEGIN;
SET LOCAL search_path TO :schema, public;
SELECT set_config('org_fixture.allocation', :'allocation', true);

INSERT INTO employee_liability
 (id,tenant_id,employee_id,source_kind,source_id,source_version,direction,
  amount_minor,currency,evidence,created_by,created_by_principal_id,authority_context)
VALUES (:'liability',:'tenant',:'employee','EXPENSE_ACTUAL',:'expense',repeat('a',64),
 'PAYABLE',10000,'INR','{}',NULL,:'principal',
 jsonb_build_object('kind','organization_grant','command_id',:'command'));

-- A principal UUID can equal a local UUID without combining the actor kinds.
DO $assert$ BEGIN
 BEGIN
  INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,
   owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by,created_by_principal_id)
  VALUES(gen_random_uuid(),:'tenant',:'liability',:'employee',repeat('a',64),
   'PAYROLL_DRAFT',gen_random_uuid(),1,1,'RESERVED',NOW()+INTERVAL '1 hour',:'local_user',:'principal');
  RAISE EXCEPTION 'both local and principal actors unexpectedly accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 BEGIN
  INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,
   owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by,created_by_principal_id)
  VALUES(gen_random_uuid(),:'tenant',:'liability',:'employee',repeat('a',64),
   'PAYROLL_DRAFT',gen_random_uuid(),1,1,'RESERVED',NOW()+INTERVAL '1 hour',NULL,NULL);
  RAISE EXCEPTION 'missing actor unexpectedly accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 BEGIN
  INSERT INTO employee_liability_allocation(id,tenant_id,liability_id,employee_id,source_version,
   owner_kind,owner_id,owner_revision,amount_minor,state,expires_at,created_by,created_by_principal_id)
  VALUES(gen_random_uuid(),:'tenant',:'liability',:'employee',repeat('a',64),
   'PAYROLL_DRAFT',gen_random_uuid(),1,1,'RESERVED',NOW()+INTERVAL '1 hour',NULL,:'foreign_tenant_principal');
  RAISE EXCEPTION 'principal installed only in another tenant unexpectedly accepted';
 EXCEPTION WHEN foreign_key_violation THEN NULL; END;
END $assert$;

INSERT INTO employee_liability_command
 (tenant_id,command_key,actor_id,actor_principal_id,operation,payload_hash,result,authority_context)
VALUES (:'tenant',:'command',NULL,:'principal','RESERVE',repeat('b',64),'{}',
 jsonb_build_object('kind','organization_grant','command_id',:'command'));

INSERT INTO employee_liability_allocation
 (id,tenant_id,liability_id,employee_id,source_version,owner_kind,owner_id,
  owner_revision,amount_minor,state,expires_at,created_by,created_by_principal_id,authority_context)
VALUES (:'allocation',:'tenant',:'liability',:'employee',repeat('a',64),
 'PAYROLL_DRAFT',:'allocation',1,10000,'RESERVED',NOW()+INTERVAL '1 hour',NULL,:'principal',
 jsonb_build_object('kind','organization_grant','command_id',:'command'));

DO $assert$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM employee_liability_event e JOIN employee_liability_allocation a
  ON a.tenant_id=e.tenant_id AND a.id=e.allocation_id
  WHERE a.id=current_setting('org_fixture.allocation')::uuid AND e.state='RESERVED' AND e.actor_id IS NULL
   AND e.actor_principal_id=a.created_by_principal_id
   AND e.authority_context=a.authority_context) THEN
  RAISE EXCEPTION 'foreign allocation journal must preserve actor kind and command';
 END IF;
END $assert$;

INSERT INTO employee_liability_payment
 (id,tenant_id,account_reference,external_reference,kind,evidence,actor_id)
VALUES (:'payment',:'tenant','SYNTHETIC:PREPAID',upper(:'command'),'SALARY_PREPAYMENT',
 '{"evidence_reference":"synthetic actual payment"}',:'local_user');
INSERT INTO employee_liability_settlement
 (id,tenant_id,allocation_id,payment_id,amount_minor,actor_id,actor_principal_id,authority_context)
VALUES (:'settlement',:'tenant',:'allocation',:'payment',10000,NULL,:'principal',
 jsonb_build_object('kind','organization_grant','command_id',:'command'));

DO $assert$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM employee_liability_allocation a
  JOIN employee_liability_settlement s ON s.tenant_id=a.tenant_id AND s.allocation_id=a.id
  JOIN employee_liability_event e ON e.tenant_id=a.tenant_id AND e.allocation_id=a.id AND e.state='SETTLED'
  WHERE a.id=current_setting('org_fixture.allocation')::uuid AND a.state='SETTLED' AND a.updated_by IS NULL
   AND a.updated_by_principal_id=s.actor_principal_id
   AND e.actor_id IS NULL AND e.actor_principal_id=s.actor_principal_id
   AND e.authority_context=s.authority_context) THEN
  RAISE EXCEPTION 'invoker cash trigger must propagate the principal atomically';
 END IF;
END $assert$;

-- Every assertion and attempted write above is rolled back, preserving evidence.
ROLLBACK;
