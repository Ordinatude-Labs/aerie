/**
 * The connector surface.
 *
 * The hub answers `GET` and `POST /connectors` on loopback only: a connector is a
 * target a bot may reach, and the person who writes one down is the owner at the
 * machine the hub runs on. The answer never carries a credential value — only
 * whether a read or write credential is set.
 */

/** One operation a connector carries: a named method and path template. */
export interface ConnectorOperation {
  /** The name a bot uses to ask for the operation, such as `create`. */
  name: string
  /** The operation kind: `read`, `query`, `create`, `update`, `delete`, or `webhook`. */
  op: string
  /** The HTTP method the connector sends. */
  method: string
  /** The path template the operation renders. */
  template: string
}

/** One connector, as the route answers it. There is no credential value in it. */
export interface Connector {
  name: string
  /** The adapter kind: `rest`, `sql`, `smtp`, `imap`, or `syslog`. */
  kind: string
  /** A SQL transport's one read statement. */
  statement?: string
  /** An SMTP or IMAP transport's login name. */
  login?: string
  /** `environment`, `project`, `board`, `queue`, or `system`. */
  scope_kind: string
  scope_id: string
  host: string
  port: number
  path_prefixes: string[]
  template: string
  /** The operations this connector carries, and no other connector's. */
  operations: ConnectorOperation[]
  /** Whether a read credential reference is set. The reference itself is not here. */
  read_credential: boolean
  /** Whether a write credential reference is set. The reference itself is not here. */
  write_credential: boolean
  allow_private: boolean
  allow_delete: boolean
  rate_limit: number
  rate_window: number
  enabled: boolean
}

/** One built-in connector preset the route offers. */
export interface ConnectorPreset {
  /** The identifier an addition names, such as `github`. */
  id: string
  /** The name a person reads. */
  title: string
  /** What the preset reaches and any limit it has. */
  summary: string
  host: string
  port: number
  path_prefixes: string[]
  scope_kind: string
  operations: ConnectorOperation[]
}

/** One deny-list entry. */
export interface ConnectorDeny {
  /** `host`, `path`, `organization`, `project`, `repository`, or `mailbox`. */
  denied: string
  value: string
  note: string
}

/** The connectors, the deny list, the presets, and the scopes and operations the route names. */
export interface Connectors {
  /** Whether the usage profile draws this surface. */
  on?: boolean
  /** True when the profile hides integrations; the hub sends no rows and refuses writes. */
  hidden?: boolean
  /** The hub's sentence about the hidden state, or empty. */
  message?: string
  connectors: Connector[]
  denies: ConnectorDeny[]
  /** The built-in presets an addition may name instead of filling every field. */
  presets: ConnectorPreset[]
  scopes: string[]
  ops: string[]
}

/** One addition, as the route takes it. A credential is a reference, never a value. */
export interface ConnectorAddition {
  action: 'add'
  /** A built-in preset to fill the fields this addition leaves empty. */
  preset?: string
  name: string
  scope_kind: string
  scope_id: string
  host: string
  port: number
  /** `rest` (default), `sql`, `smtp`, `imap`, or `syslog`. */
  transport?: string
  /** A SQL transport's one read statement. */
  statement?: string
  /** An SMTP or IMAP transport's login name. */
  login?: string
  path_prefixes: string[]
  template: string
  schema?: string
  credential?: string
  write_credential?: string
  allow_private?: boolean
  allow_delete?: boolean
  rate_limit?: number
  rate_window?: number
}

/** One assignment: which bot may read, and whether it may write. */
export interface ConnectorAssignment {
  action: 'assign'
  connector: string
  bot: string
  write: boolean
}

/** One deny-list addition. */
export interface ConnectorDenial {
  action: 'deny'
  kind: string
  value: string
  note?: string
}

/** One change the route accepts. */
export type ConnectorChange = ConnectorAddition | ConnectorAssignment | ConnectorDenial

/** The client that the integrations page uses. */
export interface ConnectorClient {
  list(): Promise<Connectors>
  change(change: ConnectorChange): Promise<Connectors>
}

/** The options for the HTTP connector client. */
export interface HttpConnectorClientOptions {
  baseUrl: string
  fetchImpl?: typeof fetch
}

/** A refusal that names the status the hub answered with. */
export class ConnectorRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'ConnectorRefused'
  }
}

/** The shape of an error body that we read. */
interface ErrorResponse {
  error?: { message?: string }
}

/** The sentence the hub sent, or one built from the status line. */
async function refusalOf(response: Response): Promise<ConnectorRefused> {
  const body = (await response.json().catch(() => null)) as ErrorResponse | null
  const message = body?.error?.message ?? ''
  if (message !== '') {
    return new ConnectorRefused(message, response.status)
  }
  return new ConnectorRefused(
    `${response.status} ${response.statusText}`.trim(),
    response.status,
  )
}

/** Reads one connector answer, refusing a non-OK status with the hub's sentence. */
async function read(response: Response): Promise<Connectors> {
  if (!response.ok) {
    throw await refusalOf(response)
  }
  return (await response.json()) as Connectors
}

/** Builds a client that reads and changes the connector route. */
export function createHttpConnectorClient(
  options: HttpConnectorClientOptions,
): ConnectorClient {
  const doFetch = options.fetchImpl ?? fetch
  const base = options.baseUrl.replace(/\/$/, '')
  const at = `${base}/connectors`

  return {
    async list() {
      return read(await doFetch(at, { method: 'GET' }))
    },
    async change(change) {
      return read(
        await doFetch(at, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(change),
        }),
      )
    },
  }
}
