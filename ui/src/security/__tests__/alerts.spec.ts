import { describe, expect, it } from 'vitest'
import { deriveAlerts, egressCounts, networkedJobs } from '../alerts'
import type { AdminAuditRow, AdminJob, AdminMachine, AdminStatus } from '../../api/admin'

const status: AdminStatus = {
  version: '9.9.9',
  protocol: '2.0',
  machines: { total: 0, active: 0 },
  jobs: { open: 0 },
  audit: { rows: 0, head_hash: '' },
  fleet_hold: null,
  hub_lease: null,
  database: 'sqlite',
  provider: { running: null, stored: null, restart_needed: false },
}

function machine(overrides: Partial<AdminMachine> = {}): AdminMachine {
  return {
    id: 'm-1',
    hostname: 'one',
    os: 'linux',
    arch: 'x86_64',
    status: 'active',
    held: null,
    integrity: 'abc',
    ...overrides,
  }
}

function job(overrides: Partial<AdminJob> = {}): AdminJob {
  return {
    id: 'j-1',
    machine: 'm-1',
    status: 'exited',
    risk_class: 'R0',
    network_policy: 'none',
    started_at: 1,
    finished_at: 2,
    reason: null,
    ...overrides,
  }
}

function event(overrides: Partial<AdminAuditRow> = {}): AdminAuditRow {
  return {
    id: 1,
    ts: 1_700_000_000,
    action: 'job.refused',
    actor: null,
    machine: 'm-1',
    detail: {},
    ...overrides,
  }
}

describe('the security alerts', () => {
  it('says nothing when the fleet is quiet', () => {
    expect(deriveAlerts(status, [machine()], [job()], [])).toEqual([])
  })

  it('puts a paused fleet first and names the reason', () => {
    const alerts = deriveAlerts(
      { ...status, fleet_hold: { reason: 'suspicious traffic', since: 1_700_000_000 } },
      [machine({ status: 'quarantined' })],
      [],
      [],
    )
    expect(alerts[0]?.id).toBe('fleet-hold')
    expect(alerts[0]?.severity).toBe('critical')
    expect(alerts[0]?.detail).toBe('suspicious traffic')
    expect(alerts[1]?.title).toBe('Machine quarantined')
  })

  it('reports a hold and a missing integrity baseline as warnings', () => {
    const alerts = deriveAlerts(
      status,
      [
        machine({ id: 'm-1', held: { reason: 'disk full', since: 5 } }),
        machine({ id: 'm-2', hostname: 'two', integrity: '' }),
      ],
      [],
      [],
    )
    expect(alerts.map((alert) => alert.title)).toEqual([
      'Machine stopped',
      'No integrity baseline',
    ])
    expect(alerts[0]?.when).toBe(5)
  })

  it('does not report a baseline for a machine that is not active', () => {
    const alerts = deriveAlerts(status, [machine({ status: 'pending', integrity: '' })], [], [])
    expect(alerts).toEqual([])
  })

  it('raises the refused jobs it reads, with the reason when one is recorded', () => {
    const alerts = deriveAlerts(status, [machine()], [], [
      event({ id: 7, detail: { reason: 'the path is outside the roots' } }),
      event({ id: 8, action: 'job.finished' }),
    ])
    expect(alerts).toHaveLength(1)
    expect(alerts[0]?.detail).toBe('the path is outside the roots')
    expect(alerts[0]?.when).toBe(1_700_000_000)
  })

  it('caps the refused rows so a storm cannot fill the page', () => {
    const events = Array.from({ length: 9 }, (_, index) => event({ id: index + 1 }))
    const alerts = deriveAlerts(status, [machine()], [], events)
    expect(alerts.filter((alert) => alert.title === 'A job was refused')).toHaveLength(5)
  })

  it('counts the running work and keeps the wording singular for one', () => {
    const one = deriveAlerts(status, [machine()], [job({ status: 'running' })], [])
    expect(one.at(-1)?.title).toBe('1 job running')
    const two = deriveAlerts(
      status,
      [machine()],
      [job({ status: 'running' }), job({ id: 'j-2', status: 'running' })],
      [],
    )
    expect(two.at(-1)?.title).toBe('2 jobs running')
  })

  it('groups the jobs by network policy', () => {
    const rows = egressCounts([
      job({ network_policy: 'none' }),
      job({ id: 'j-2', network_policy: 'allowlist' }),
      job({ id: 'j-3', network_policy: 'none' }),
    ])
    expect(rows).toEqual([
      { policy: 'allowlist', count: 1 },
      { policy: 'none', count: 2 },
    ])
  })

  it('returns only the jobs that were allowed past the loopback', () => {
    const jobs = [job({ network_policy: 'none' }), job({ id: 'j-2', network_policy: 'hub' })]
    expect(networkedJobs(jobs).map((row) => row.id)).toEqual(['j-2'])
  })
})
