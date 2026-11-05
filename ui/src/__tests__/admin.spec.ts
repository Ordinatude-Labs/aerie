import { describe, expect, it } from 'vitest'
import { AdminRefused, createHttpAdminClient } from '../api/admin'

function respond(
  status: number,
  body: unknown,
): { status: number; ok: boolean; json: () => Promise<unknown> } {
  return {
    status,
    ok: status >= 200 && status < 300,
    json: () => Promise.resolve(body),
  }
}

function client(status: number, body: unknown) {
  const calls: string[] = []
  const fetchImpl = ((url: string) => {
    calls.push(url)
    return Promise.resolve(respond(status, body))
  }) as unknown as typeof fetch
  return {
    calls,
    client: createHttpAdminClient({
      baseUrl: 'http://hub.test',
      token: 'secret-token',
      fetchImpl,
    }),
  }
}

describe('the admin client', () => {
  it('reads the fleet status', async () => {
    const { client: admin, calls } = client(200, {
      version: '0.0.0',
      protocol: '2.0',
      machines: { total: 2, active: 1 },
      jobs: { open: 3 },
      audit: { rows: 4, head_hash: 'ab' },
      fleet_hold: null,
      hub_lease: null,
      database: 'sqlite',
      provider: { running: null, stored: null, restart_needed: false },
    })
    const status = await admin.status()
    expect(status.machines.active).toBe(1)
    expect(status.jobs.open).toBe(3)
    expect(calls[0]).toBe('http://hub.test/admin/status')
  })

  it('unwraps the lists the routes return', async () => {
    const machines = client(200, {
      machines: [
        { id: 'm-1', hostname: 'one', os: 'linux', arch: 'x86_64', status: 'active' },
      ],
    })
    expect(await machines.client.machines()).toHaveLength(1)

    const jobs = client(200, {
      jobs: [
        {
          id: 'j-1',
          machine: 'm-1',
          status: 'exited',
          risk_class: 'R0',
          started_at: 1,
          finished_at: 2,
          reason: null,
        },
      ],
    })
    expect((await jobs.client.jobs())[0]?.status).toBe('exited')

    const desktops = client(200, {
      desktops: [
        {
          session: 's-1',
          machine: 'm-1',
          image: 'debian-xfce',
          display: ':99',
          viewer: 'owner',
          input: false,
          started_at: 1,
        },
      ],
    })
    expect((await desktops.client.desktops())[0]?.session).toBe('s-1')
  })

  it('reads the captures and keeps what the hub computed', async () => {
    // The banner shows the seconds left that the hub computed, so a browser whose clock is wrong
    // cannot say a consent has more time than it has.
    const captures = client(200, {
      captures: [
        {
          machine: 'm-1',
          hostname: 'laptop',
          kind: 'screen',
          account: 'ryan',
          started: 1_700_000_000,
          ends: 1_700_000_600,
          seconds_left: 512,
        },
      ],
    })
    const read = await captures.client.captures()
    expect(read).toHaveLength(1)
    expect(read[0]?.hostname).toBe('laptop')
    expect(read[0]?.seconds_left).toBe(512)
    expect(captures.calls[0]).toBe('http://hub.test/admin/captures')
  })

  it('narrows the audit list the hub sends', async () => {
    const events = Array.from({ length: 10 }, (_, index) => ({
      id: index,
      ts: index,
      action: 'job.finished',
      actor: null,
      machine: null,
      detail: {},
    }))
    const { client: admin } = client(200, { events })
    expect(await admin.audit(3)).toHaveLength(3)
  })

  it('names a refused key and an unprivileged one differently', async () => {
    const refused = client(401, {})
    await expect(refused.client.status()).rejects.toBeInstanceOf(AdminRefused)
    await expect(refused.client.status()).rejects.toThrow('refused the key')

    const unprivileged = client(403, {})
    await expect(unprivileged.client.status()).rejects.toThrow('admin role')
  })

  it('reports an unexpected status with the path', async () => {
    const { client: admin } = client(500, {})
    await expect(admin.status()).rejects.toThrow('answered 500 for /admin/status')
  })
})
