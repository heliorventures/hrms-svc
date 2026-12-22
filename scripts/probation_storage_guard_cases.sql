-- Execute only against an isolated schema with the actual probation migration installed.
-- Harness supplies :tenant_id, :probation_employee_id and :legacy_employee_id.
-- All mutations roll back; exceptions demonstrate expected rejection, not a service test.
BEGIN;
SELECT set_config('test.probation_tenant', :'tenant_id', true);
SELECT set_config('test.probation_subject', :'probation_employee_id', true);
SELECT set_config('test.probation_legacy', :'legacy_employee_id', true);
DO $test$
DECLARE subject uuid := current_setting('test.probation_subject')::uuid;
        tenant uuid := current_setting('test.probation_tenant')::uuid;
        failed boolean := false;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM employee WHERE id=subject AND tenant_id=tenant AND status='PROBATION') THEN
    RAISE EXCEPTION 'fixture subject must be on probation';
  END IF;
  BEGIN
    UPDATE employee SET status='ACTIVE' WHERE id=subject AND tenant_id=tenant;
  EXCEPTION WHEN SQLSTATE 'PBP01' THEN failed := true;
  END;
  IF NOT failed THEN RAISE EXCEPTION 'generic activation bypassed probation decision'; END IF;

  failed := false;
  BEGIN
    UPDATE employee SET confirmation_date=CURRENT_DATE, confirmation_provenance='HR_CONFIRMED'
    WHERE id=subject AND tenant_id=tenant;
  EXCEPTION WHEN SQLSTATE 'PBP01' THEN failed := true;
  END;
  IF NOT failed THEN RAISE EXCEPTION 'generic confirmation fabricated provenance'; END IF;
END $test$;
INSERT INTO probation_policy_version(id,tenant_id,version,duration_months,topology,workflow_id,effective_from,reason,created_by)
VALUES ('00000000-0000-0000-0000-000000000201',current_setting('test.probation_tenant')::uuid,1,3,'HOD_HR','00000000-0000-0000-0000-000000000208','2026-01-01','Fixture','00000000-0000-0000-0000-000000000204');
INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,state,created_by)
VALUES ('00000000-0000-0000-0000-000000000202',current_setting('test.probation_tenant')::uuid,current_setting('test.probation_subject')::uuid,1,'00000000-0000-0000-0000-000000000201','HOD_HR','2026-06-01','2026-09-01','2026-09-01','BLOCKED','00000000-0000-0000-0000-000000000204');
DO $test$
DECLARE failed boolean := false;
BEGIN
  BEGIN
    UPDATE probation_case_revision SET joining_date='2026-05-01'
    WHERE id='00000000-0000-0000-0000-000000000202';
  EXCEPTION WHEN SQLSTATE 'PBP02' THEN failed := true;
  END;
  IF NOT failed THEN RAISE EXCEPTION 'case facts were rewritten in place'; END IF;
  failed := false;
  BEGIN
    UPDATE probation_case_revision SET state='CONFIRMED',confirmation_date='2026-09-01',
      hr_actor_user_id='00000000-0000-0000-0000-000000000204',decided_at=now(),decision_reason='approved'
    WHERE id='00000000-0000-0000-0000-000000000202';
  EXCEPTION WHEN SQLSTATE 'PBP02' THEN failed := true;
  END;
  IF NOT failed THEN RAISE EXCEPTION 'blocked case skipped approval stages'; END IF;
END $test$;
UPDATE probation_case_revision SET state='SUPERSEDED' WHERE id='00000000-0000-0000-0000-000000000202';
INSERT INTO probation_case_revision(id,tenant_id,employee_id,revision,policy_id,topology,joining_date,baseline_eligible_from,eligible_from,hod_employee_id,hod_user_id,state,created_by)
VALUES ('00000000-0000-0000-0000-000000000203',current_setting('test.probation_tenant')::uuid,current_setting('test.probation_subject')::uuid,2,'00000000-0000-0000-0000-000000000201','HOD_HR','2026-06-01','2026-09-01','2026-09-01','00000000-0000-0000-0000-000000000205','00000000-0000-0000-0000-000000000206','HOD_REVIEW','00000000-0000-0000-0000-000000000204');
UPDATE probation_case_revision SET state='HR_REVIEW',assessment='Meets expectations',recommendation='CONFIRM',hod_actor_user_id='00000000-0000-0000-0000-000000000206',hod_decided_at=now() WHERE id='00000000-0000-0000-0000-000000000203';
UPDATE probation_case_revision SET state='CONFIRMED',confirmation_date='2026-09-01',hr_actor_user_id='00000000-0000-0000-0000-000000000204',decided_at=now(),decision_reason='Approved' WHERE id='00000000-0000-0000-0000-000000000203';
DO $test$
DECLARE failed boolean := false;
BEGIN
  BEGIN
    UPDATE employee SET status='ACTIVE',confirmation_date='2026-09-01',confirmation_provenance='HR_CONFIRMED'
     WHERE id=current_setting('test.probation_subject')::uuid AND tenant_id=current_setting('test.probation_tenant')::uuid;
  EXCEPTION WHEN SQLSTATE 'PBP01' THEN failed := true;
  END;
  IF NOT failed THEN RAISE EXCEPTION 'confirmation without an outcome event succeeded'; END IF;
END $test$;
INSERT INTO probation_outcome_event(id,tenant_id,employee_id,case_revision_id,outcome,release_status,confirmation_revision)
VALUES ('00000000-0000-0000-0000-000000000207',current_setting('test.probation_tenant')::uuid,current_setting('test.probation_subject')::uuid,'00000000-0000-0000-0000-000000000203','CONFIRMED','PENDING',1);
UPDATE employee SET status='ACTIVE',confirmation_date='2026-09-01',confirmation_provenance='HR_CONFIRMED'
 WHERE id=current_setting('test.probation_subject')::uuid AND tenant_id=current_setting('test.probation_tenant')::uuid;
DO $test$
DECLARE legacy uuid := current_setting('test.probation_legacy')::uuid;
        tenant uuid := current_setting('test.probation_tenant')::uuid;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM employee WHERE id=legacy AND tenant_id=tenant AND status='ACTIVE' AND probation_classification='UNKNOWN') THEN
    RAISE EXCEPTION 'fixture legacy record must be ACTIVE and UNKNOWN';
  END IF;
  UPDATE employee SET first_name=first_name WHERE id=legacy AND tenant_id=tenant;
  IF NOT EXISTS (SELECT 1 FROM employee WHERE id=legacy AND tenant_id=tenant AND status='ACTIVE' AND probation_classification='UNKNOWN') THEN
    RAISE EXCEPTION 'legacy classification changed without review';
  END IF;
END $test$;
ROLLBACK;
