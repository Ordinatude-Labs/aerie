/**
 * The read-only admin surface.
 *
 * Every call is a `GET` against `/admin/*` with an API key that carries the
 * admin role. Nothing here changes state: the hub serves reads only, because a
 * browser tab is the easiest thing in this system to leave open.
 */

/** The status of the fleet. */
export interface AdminStatus {
  version: string
  protocol: string
  machines: { total: number; active: number }
  jobs: { open: number }
  audit: { rows: number; head_hash: string }
  fleet_hold: { reason: string; since: number } | null
  /** Which hub holds the lease, and for how long. Null before one takes it. */
  hub_lease: { holder: string; epoch: number; expires_at: number } | null
  /** The store's dialect: `sqlite` or `postgres`. */
  database: string
  /**
   * The model provider the running hub answers with, and the one the store holds. They differ when
   * a provider was added after startup: the chat path takes its endpoint once, so the new one is in
   * use only after a restart.
   */
  provider: {
    running: { base_url: string; model: string } | null
    stored: { name: string; base_url: string; model: string | null } | null
    restart_needed: boolean
  }
}

/** One enrolled machine. */
export interface AdminMachine {
  id: string
  hostname: string
  os: string
  arch: string
  status: string
  /** The hold, when the machine is stopped. Null when it is ready. */
  held: { reason: string; since: number } | null
  /** The binary hash recorded on the first heartbeat, or empty when none is. */
  integrity: string
}

/** One live desktop session. */
export interface AdminDesktop {
  session: string
  machine: string
  image: string
  display: string
  viewer: string
  input: boolean
  started_at: number
}

/** One job. */
export interface AdminJob {
  id: string
  machine: string
  status: string
  risk_class: string
  /** The network policy the job ran under: `none`, `hub`, or `allowlist`. */
  network_policy: string
  started_at: number | null
  finished_at: number | null
  reason: string | null
}

/** One audit row. */
export interface AdminAuditRow {
  id: number
  ts: number
  action: string
  actor: string | null
  machine: string | null
  detail: Record<string, unknown>
}

/** One member of a team. */
export interface AdminTeamMember {
  member: string
  user: string
  name: string
  /** `invited`, `active`, `suspended`, or `left`. */
  status: string
  joined_at: number
}

/** One invitation. The token is never part of this. */
export interface AdminTeamInvitation {
  invitation: string
  role: string
  scope_type: string
  scope_id: string
  expires_at: number
  accepted: boolean
  revoked: boolean
}

/** One role a team can use. */
export interface AdminTeamRole {
  role: string
  name: string
  builtin: boolean
  permissions: string[]
}

/** One team with its members, invitations, and roles. */
export interface AdminTeam {
  id: string
  name: string
  slug: string
  members: AdminTeamMember[]
  invitations: AdminTeamInvitation[]
  roles: AdminTeamRole[]
}

/** One secret provider, as the interface shows it. The credential is never here. */
export interface AdminSecretProvider {
  name: string
  /** The backend: `age`, `vault`, `bitwarden`, `onepassword`, and so on. */
  kind: string
  enabled: boolean
  /** The host of a network backend, or empty. */
  host: string
  /** The path of a local backend, or empty. */
  path: string
  allowed_vaults: string[]
  allowed_items: string[]
  rate_limit_per_min: number
  /** The last check, or null when it was never checked. */
  health: {
    status: string
    at: number
    error_class: string
    latency_ms: number
  } | null
}

/** One secret a job asked for, waiting for an answer. There is no value yet. */
export interface AdminSecretRequest {
  lease: string
  machine: string
  job: string
  /** The `secret://` reference, or empty when the job named only a purpose. */
  reference: string
  /** How the value will be handed to the child: `fd`, `stdin`, or `file`. */
  scope: string
  /** The variable the child reads, for `fd` and `file`. */
  field: string
  /** The subtask whose process asked, when the job carries one. */
  subtask?: string | null
  /** The kind of that subtask, when it is still in the store. */
  subtask_kind?: string | null
  purpose: string
  requested_at: number
  waiting_secs: number
}

/** The secrets page: the providers, and the queue of requests. */
export interface AdminSecrets {
  providers: AdminSecretProvider[]
  requests: AdminSecretRequest[]
}

/** One capture that a machine reports as running. It carries no content. */
export interface AdminCapture {
  /** The machine identifier. */
  machine: string
  /** The machine's hostname, which is what the banner names. */
  hostname: string
  /** `screen`, `audio`, `video`, `clipboard`, or `input`. */
  kind: string
  /** The account whose consent allows it. */
  account: string
  /** The second it started, in unix time. */
  started: number
  /** The second its consent expires, in unix time. */
  ends: number
  /** The seconds it has left, which the hub computes so a clock here cannot disagree. */
  seconds_left: number
}

/** What the interface sends to add one provider. The credential is the sealed one's plaintext. */
export interface NewProvider {
  name: string
  kind: string
  auth_mode?: string
  path?: string
  host?: string
  allowed_vaults?: string[]
  allowed_items?: string[]
  rate_limit_per_min?: number
  credential?: string
}

/** One provider as the write route answers it. The credential is not in it. */
export interface AddedProvider {
  name: string
  kind: string
  enabled: boolean
  host: string
  path: string
  allowed_vaults: string[]
  allowed_items: string[]
  rate_limit_per_min: number
}

/** The setup token header that the write route requires. */
export const SETUP_TOKEN_HEADER = 'X-Aerie-Setup-Token'

/** The client that the security view uses. */
export interface AdminClient {
  status(): Promise<AdminStatus>
  machines(): Promise<AdminMachine[]>
  desktops(): Promise<AdminDesktop[]>
  jobs(): Promise<AdminJob[]>
  audit(limit?: number): Promise<AdminAuditRow[]>
  teams(): Promise<AdminTeam[]>
  secrets(): Promise<AdminSecrets>
  captures(): Promise<AdminCapture[]>
  /**
   * Adds one provider. This is the only write on the admin surface, and it needs a setup token
   * issued at the hub's own terminal: a tab on its own cannot add a provider.
   */
  addProvider(request: NewProvider, setupToken: string): Promise<AddedProvider>
}

/** The options for the HTTP admin client. */
export interface HttpAdminClientOptions {
  baseUrl: string
  token: string
  fetchImpl?: typeof fetch
}

/** A refusal that names the status the hub answered with. */
export class AdminRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'AdminRefused'
  }
}

async function read<T>(
  fetchImpl: typeof fetch,
  baseUrl: string,
  token: string,
  path: string,
): Promise<T> {
  const response = await fetchImpl(`${baseUrl}${path}`, {
    method: 'GET',
    headers: { Authorization: `Bearer ${token}` },
  })
  if (response.status === 401) {
    throw new AdminRefused('The hub refused the key.', 401)
  }
  if (response.status === 403) {
    throw new AdminRefused(
      'This key is valid but has no admin role. Issue one with `aerie-hub apikey new --admin`.',
      403,
    )
  }
  if (!response.ok) {
    throw new AdminRefused(
      `The hub answered ${response.status} for ${path}.`,
      response.status,
    )
  }
  return (await response.json()) as T
}

/** Builds a client that reads the admin routes over HTTP. */
export function createHttpAdminClient(options: HttpAdminClientOptions): AdminClient {
  const doFetch = options.fetchImpl ?? fetch
  const base = options.baseUrl.replace(/\/$/, '')
  return {
    async status() {
      return read<AdminStatus>(doFetch, base, options.token, '/admin/status')
    },
    async machines() {
      const body = await read<{ machines: AdminMachine[] }>(
        doFetch,
        base,
        options.token,
        '/admin/machines',
      )
      return body.machines
    },
    async desktops() {
      const body = await read<{ desktops: AdminDesktop[] }>(
        doFetch,
        base,
        options.token,
        '/admin/desktops',
      )
      return body.desktops
    },
    async jobs() {
      const body = await read<{ jobs: AdminJob[] }>(
        doFetch,
        base,
        options.token,
        '/admin/jobs',
      )
      return body.jobs
    },
    async secrets() {
      return read<AdminSecrets>(doFetch, base, options.token, '/admin/secrets')
    },
    async addProvider(request, setupToken) {
      const response = await doFetch(`${base}/admin/providers`, {
        method: 'POST',
        headers: {
          Authorization: `Bearer ${options.token}`,
          'Content-Type': 'application/json',
          [SETUP_TOKEN_HEADER]: setupToken,
        },
        body: JSON.stringify(request),
      })
      const body = (await response.json()) as AddedProvider & {
        error?: { message?: string }
      }
      if (!response.ok) {
        throw new AdminRefused(
          body.error?.message ?? 'The hub refused the provider.',
          response.status,
        )
      }
      return body
    },
    async captures() {
      const body = await read<{ captures: AdminCapture[] }>(
        doFetch,
        base,
        options.token,
        '/admin/captures',
      )
      return body.captures
    },
    async teams() {
      const body = await read<{ teams: AdminTeam[] }>(
        doFetch,
        base,
        options.token,
        '/admin/teams',
      )
      return body.teams
    },
    async audit(limit = 50) {
      // The hub answers with its own cap, so the narrowing happens here and the
      // view never assumes a page size the server did not promise.
      const body = await read<{ events: AdminAuditRow[] }>(
        doFetch,
        base,
        options.token,
        '/admin/audit',
      )
      return body.events.slice(0, limit)
    },
  }
}
