"""Real Payroll algorithms under the guarded, multi-tenant loan test adapter.

Production helpers are single-company SECURITY DEFINER authorities installed by a
catalog-bound operator flow. This disposable fixture already owns its input tables;
it uses SECURITY INVOKER and admits only registered synthetic fixture tenants. No
production installer or privilege-isolation assertion is relaxed by this adapter.
"""
import hashlib
from pathlib import Path
import sys


GRANTS = Path(__file__).resolve().parents[2] / 'hrms-database/provisioning/runtime-grants'
sys.path.insert(0, str(GRANTS))
import payroll_authority as authority
import monthly_input_authority as monthly


SOURCE_TARGET = dict(systemId='1', database='company_loan_fixture', schema='tenant_loan_fixture',
    tenantId='00000000-0000-4000-8000-000000000001', owner='company_loan_fixture_owner', sourceOwner='loan_fixture')
BODY_SHA256 = 'e22649de0f5ee41ce7d1a2cfa09cb1fc2cd0405258068d918ebfbcabe6587529'
SOURCE_BINDING = ("IF pg_catalog.current_database() <> 'company_loan_fixture' OR p_tenant IS DISTINCT FROM "
    "'00000000-0000-4000-8000-000000000001'::uuid THEN\n"
    " RAISE EXCEPTION 'PAYROLL_AUTHORITY_TENANT_MISMATCH' USING ERRCODE='42501';\nEND IF;\n")
FIXTURE_BINDING = ("IF pg_catalog.current_database() <> 'loan_phase_a' OR session_user <> 'loan_fixture'"
    " OR p_tenant IS NULL OR p_tenant='00000000-0000-0000-0000-000000000000'::uuid"
    " OR NOT EXISTS(SELECT 1 FROM kabipay_ops.tenant t WHERE t.id=p_tenant AND t.status='ACTIVE' AND NOT t.is_deleted) THEN\n"
    " RAISE EXCEPTION 'PAYROLL_AUTHORITY_TENANT_MISMATCH' USING ERRCODE='42501';\nEND IF;\n")


def source_bodies():
    return (*authority._bodies(SOURCE_TARGET), monthly.body(SOURCE_TARGET))


def adapted_bodies():
    bodies = source_bodies()
    if hashlib.sha256('\0'.join(bodies).encode('utf-8')).hexdigest() != BODY_SHA256:
        raise ValueError('payroll authority body contract changed; review fixture binding differences')
    if any(body.count(SOURCE_BINDING) != 1 for body in bodies):
        raise ValueError('payroll authority binding contract changed')
    return tuple(body.replace(SOURCE_BINDING, FIXTURE_BINDING)
                 .replace('"tenant_loan_fixture".', '"loan_test".') for body in bodies)


def fixture_authority_sql():
    lines = ["""DO $loan_payroll_admission$ BEGIN
 IF current_database()<>'loan_phase_a' OR session_user<>'loan_fixture'
 OR NOT EXISTS(SELECT 1 FROM pg_database d JOIN pg_roles r ON r.oid=d.datdba
   WHERE d.datname=current_database() AND r.rolname='loan_fixture')
 THEN RAISE EXCEPTION 'LOAN_FIXTURE_PAYROLL_TARGET_REQUIRED' USING ERRCODE='42501'; END IF;
END $loan_payroll_admission$;"""]
    names = (*authority.FUNCTIONS, monthly.NAME)
    if names != ('hrms_lock_payroll_inputs_v1', 'hrms_payroll_input_fingerprint_v1', 'hrms_lock_payroll_period_input_v1'):
        raise ValueError('payroll authority function contract changed')
    for name, body in zip(names, adapted_bodies()):
        fingerprint = name == authority.FUNCTIONS[1]
        result, volatility = ('text', 'STABLE') if fingerprint else ('void', 'VOLATILE')
        lines.append(f'CREATE FUNCTION "loan_test"."{name}"(p_tenant uuid) RETURNS {result} LANGUAGE plpgsql {volatility} SECURITY INVOKER\n'
            'SET search_path = pg_catalog, pg_temp\n' + ('' if fingerprint else "SET lock_timeout = '15s'\n")
            + 'AS $loan_payroll_body$' + body + '$loan_payroll_body$;')
        lines.append(f'REVOKE ALL ON FUNCTION "loan_test"."{name}"(uuid) FROM PUBLIC;')
    return '\n'.join(lines)
