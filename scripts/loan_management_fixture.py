"""Emit the real organization dependencies used by current loan authority reads.

The company foundation is applied unchanged. The later runtime migration spans
unrelated domains, so only its complete ALTER statements for management and loan
actor attribution are selected. No relationship, principal or authority is seeded.
"""
from pathlib import Path
import re
import xml.etree.ElementTree as ET


DATABASE_ROOT = Path(__file__).resolve().parents[2] / 'hrms-database'
NS = '{http://www.liquibase.org/xml/ns/dbchangelog}'
MIGRATIONS = DATABASE_ROOT / 'changelog/migrations'


def forward_sql(file):
    root = ET.parse(MIGRATIONS / file).getroot()
    return '\n'.join(node.text or '' for change in root.findall(NS + 'changeSet')
                     for node in change.findall(NS + 'sql'))


def management_sql():
    foundation = forward_sql('0112_company_management_foundation/company_management_foundation.xml')
    runtime = forward_sql('0115_organization_tenant_runtime/organization_tenant_runtime.xml')
    alterations = re.findall(
        r'ALTER TABLE "\$\{schema\}"\.(management_assignment|loan_posting|loan_audit_event)\b[^;]*;',
        runtime,
    )
    expected = {'management_assignment': 4, 'loan_posting': 2, 'loan_audit_event': 2}
    if {table: alterations.count(table) for table in expected} != expected:
        raise ValueError('organization runtime fixture contract changed; review the forward DDL')
    statements = re.findall(
        r'ALTER TABLE "\$\{schema\}"\.(?:management_assignment|loan_posting|loan_audit_event)\b[^;]*;',
        runtime,
    )
    return (foundation + '\n' + '\n'.join(statements)).replace('${schema}', 'loan_test')
