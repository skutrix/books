import { useQuery } from '@tanstack/react-query'
import { api, type Company, type ReportPeriods } from './api'
import { today } from './format'

/** The usual report periods, which follow the company's fiscal year. */
export const useReportPeriods = (company: Company) =>
  useQuery({
    queryKey: ['report-periods', company.id, company.fiscal_year_end_month, today()],
    queryFn: () => api<ReportPeriods>(`/companies/${company.id}/reports/periods`),
  })

/** What to call the company's year: the word "fiscal" is only needed when it is not a calendar year. */
export const yearName = (company: Company) => (company.fiscal_year_end_month === 12 ? 'year' : 'fiscal year')
