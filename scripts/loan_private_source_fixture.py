"""Actual forward private-source contract for the guarded financial fixture.

The ORM adapter already declares separation's 0066 columns. Keep the real 0066
constraints, then install complete 0125, including legacy fences and retirement
proof checks. No 0126 destructive retirement or substitute privacy functions.
"""
import re
import xml.etree.ElementTree as ET
from loan_management_fixture import forward_sql, MIGRATIONS, NS


SOURCE = '0125_private_event_source/private_event_source.xml'
GUARD = """DO $fixture$
BEGIN
 IF current_database()<>'loan_phase_a' OR session_user<>'loan_fixture'
 OR (SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname=current_database())<>'loan_fixture'
 THEN RAISE EXCEPTION 'Refusing non-owned private-source loan fixture'; END IF;
END $fixture$;"""


def forward_source():
    return forward_sql(SOURCE)


def statement(source, pattern):
    matches = re.findall(pattern, source, re.DOTALL)
    if len(matches) != 1:
        raise ValueError('private-source prerequisite DDL changed; review its complete statement')
    return matches[0]


def validate_predeclared_offboarding_columns():
    source = ET.parse(MIGRATIONS / '0066_lifecycle_validation_integrity/lifecycle_validation_integrity.xml')
    change = next(node for node in source.getroot().findall(NS + 'changeSet')
                  if node.attrib['id'] == '0066-001-due-separation-offboarding')
    allowed = {'comment', 'rollback', 'addColumn', 'addUniqueConstraint', 'addForeignKeyConstraint', 'sql'}
    if any(node.tag.removeprefix(NS) not in allowed for node in change):
        raise ValueError('offboarding fixture forward elements changed; review the migration')
    additions = change.findall(NS + 'addColumn')
    if len(additions) != 1 or additions[0].attrib['tableName'] != 'separation' or [
        (column.attrib['name'], column.attrib['type']) for column in additions[0]
    ] != [('offboarded_at', 'TIMESTAMPTZ'), ('offboarding_event_id', 'UUID')]:
        raise ValueError('offboarding fixture predeclared columns changed; review the migration')


def private_source_sql(translator):
    validate_predeclared_offboarding_columns()
    runtime = forward_sql('0115_organization_tenant_runtime/organization_tenant_runtime.xml')
    history = forward_sql('0121_organization_source_history/organization_source_history.xml')
    pieces = [GUARD]
    for file, ids in (
        ('0026_integrations/integrations.xml', {'0026-002-create-webhook-subscription', '0026-003-create-webhook-delivery-log'}),
        ('0027_communication_audit/communication_audit.xml', {'0027-003-create-audit-log'}),
        ('0030_outbox_events/outbox_events.xml', {'0030-001-create-outbox-event'}),
        ('0051_employee_self_service_readiness/employee_self_service_readiness.xml', {'0051-03-append-only-audit-log'}),
        ('0076_anonymous_surveys/anonymous_surveys.xml', {'0076-001-survey'}),
    ):
        pieces.append(translator.migration_sql('changelog/migrations/' + file,
                      change_set_ids=ids, defer_foreign_keys=False))
    pieces.extend((
        statement(runtime, r'CREATE TABLE "\$\{schema\}"\.company_event_outbox\s*\([^;]*;'),
        statement(runtime, r'CREATE INDEX company_event_outbox_capture\b[^;]*;'),
        statement(history, r'ALTER TABLE "\$\{schema\}"\.company_event_outbox ADD COLUMN source_position\b[^;]*;'),
        statement(history, r'ALTER TABLE "\$\{schema\}"\.audit_log ADD COLUMN organization_history_position\b[^;]*;'),
        statement(history, r'CREATE UNIQUE INDEX organization_audit_history_position\b[^;]*;'),
        statement(history, r'CREATE UNIQUE INDEX organization_outbox_source_position\b[^;]*;'),
        # Only predeclared ORM columns are omitted. All real 0066 constraints,
        # index and check SQL are applied, including its deferred original FK.
        translator.migration_sql('changelog/migrations/0066_lifecycle_validation_integrity/lifecycle_validation_integrity.xml',
            change_set_ids={'0066-001-due-separation-offboarding'},
            element_names={'addUniqueConstraint', 'addForeignKeyConstraint', 'sql'}),
        forward_source(),
    ))
    return '\n'.join(pieces).replace('${schema}', 'loan_test')
