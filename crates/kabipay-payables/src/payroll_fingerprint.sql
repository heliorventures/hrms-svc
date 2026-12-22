WITH employees AS (
 SELECT value::uuid AS id FROM jsonb_array_elements_text($2::jsonb)
), claims AS (
 SELECT e.* FROM expense e JOIN employees x ON x.id=e.employee_id
 WHERE e.tenant_id=$1 AND NOT e.is_deleted
 AND e.status IN ('APPROVED','PARTIAL_APPROVED') AND e.approved_amount>0 AND e.expense_date<=$3
 AND (e.payment_status<>'PAID' OR EXISTS(
   SELECT 1 FROM employee_liability l WHERE l.tenant_id=e.tenant_id
   AND l.source_kind='EXPENSE_ACTUAL' AND l.source_id=e.id))
), sources AS (
 SELECT l.* FROM employee_liability l JOIN employees x ON x.id=l.employee_id
 WHERE l.tenant_id=$1 AND (
   (l.source_kind='EXPENSE_ACTUAL' AND EXISTS(SELECT 1 FROM claims c WHERE c.id=l.source_id))
   OR l.source_kind IN ('LWP_REFUND','LWP_RECOVERY'))
), committed AS (
 SELECT a.* FROM employee_liability_allocation a JOIN sources s ON s.id=a.liability_id
 WHERE a.tenant_id=$1 AND a.state IN ('TRANSFERRED','PAYMENT_HELD','SETTLED')
), prepayments AS (
 SELECT p.* FROM employee_salary_prepayment p JOIN employees x ON x.id=p.employee_id
 WHERE p.tenant_id=$1 AND p.year=$5 AND p.month=$6
), decisions AS (
 SELECT DISTINCT ON(d.expense_id) d.* FROM expense_tax_decision d
 JOIN claims c ON c.id=d.expense_id WHERE d.tenant_id=$1
 ORDER BY d.expense_id,d.revision DESC
), policies AS (
 SELECT DISTINCT ON(p.category_id,p.fiscal_year) p.* FROM expense_tax_policy p
 WHERE p.tenant_id=$1 AND p.effective_from<=$4
 AND (p.effective_until IS NULL OR p.effective_until>=$4)
 AND p.fiscal_year=(EXTRACT(YEAR FROM $4::date)::integer-CASE WHEN EXTRACT(MONTH FROM $4::date)<4 THEN 1 ELSE 0 END)
 AND EXISTS(SELECT 1 FROM claims c WHERE c.expense_category_id=p.category_id)
 ORDER BY p.category_id,p.fiscal_year,p.revision DESC
)
SELECT jsonb_build_object(
 'employees',(SELECT COALESCE(jsonb_agg(id ORDER BY id),'[]') FROM employees),
 'claims',(SELECT COALESCE(jsonb_agg(to_jsonb(c)-'updated_at'-'payment_status'-'paid_at'-'payment_reference' ORDER BY c.id),'[]') FROM claims c),
 'liabilities',(SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.id),'[]') FROM sources s),
 'allocations',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id),'[]') FROM committed a),
 'tax_lineage',(SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY t.allocation_id),'[]') FROM employee_liability_claim_tax t JOIN committed a ON a.id=t.allocation_id WHERE t.tenant_id=$1),
 'cash',(SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.id),'[]') FROM employee_liability_settlement s JOIN committed a ON a.id=s.allocation_id WHERE s.tenant_id=$1),
 'tax',(SELECT COALESCE(jsonb_agg(to_jsonb(d) ORDER BY d.expense_id),'[]') FROM decisions d),
 'policy',(SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.category_id),'[]') FROM policies p),
 'prepayments',(SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.id),'[]') FROM prepayments p),
 'prepayment_corrections',(SELECT COALESCE(jsonb_agg(to_jsonb(c) ORDER BY c.id),'[]') FROM employee_salary_prepayment_correction c JOIN prepayments p ON p.id=c.prepayment_id WHERE c.tenant_id=$1),
 'applications',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.prepayment_id),'[]') FROM employee_salary_prepayment_application a JOIN prepayments p ON p.id=a.prepayment_id WHERE a.tenant_id=$1),
 'liability_policy',(SELECT to_jsonb(p) FROM payroll_liability_policy p WHERE p.tenant_id=$1 AND p.effective_from<=$4 ORDER BY p.effective_from DESC,p.revision DESC LIMIT 1),
 'adjustments',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id),'[]') FROM payroll_lwp_adjustment a JOIN employees x ON x.id=a.employee_id WHERE a.tenant_id=$1)
) AS snapshot
