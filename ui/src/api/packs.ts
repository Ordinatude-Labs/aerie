/**
 * The domain pack route.
 *
 * `GET /packs` lists what this build ships and what is installed; `POST /packs` takes one explicit
 * action on a pack. The route is loopback only, so there is no API key here: a pack is installed and
 * approved at the machine the hub runs on, and the page is a window onto that machine.
 *
 * A pack is data. Nothing in this client installs, approves, or enables anything except through a
 * button a person pressed, and the hub keeps those acts apart.
 */

/** One role a pack suggests. */
export interface PackRole {
  id: string
  title: string
  instructions: string
}

/** Another name for a role in a pack. */
export interface PackAlias {
  alias: string
  role: string
}

/** One task type and the evidence a finished task has to show. */
export interface PackTaskType {
  id: string
  title: string
  evidence: string[]
}

/** A workspace file a pack proposes. */
export interface PackFileTemplate {
  path: string
  content: string
}

/** A prompt fragment. */
export interface PackPrompt {
  id: string
  text: string
}

/** A checklist. */
export interface PackChecklist {
  id: string
  items: string[]
}

/** A connector preset. A pack may only propose one, never switch it on. */
export interface PackConnectorPreset {
  name: string
  host: string
  path_prefixes: string[]
  credential: string
  enabled: boolean
}

/** A sandbox profile preset. */
export interface PackSandboxProfile {
  name: string
  network: string
}

/** An example routine. A pack may only propose one, never switch it on. */
export interface PackRoutineExample {
  name: string
  instructions: string
  enabled: boolean
}

/** The readable content of a pack: the roles, task types, and templates it describes. */
export interface PackContent {
  id: string
  name: string
  version: string
  description: string
  roles: PackRole[]
  aliases: PackAlias[]
  task_types: PackTaskType[]
  workspace_files: PackFileTemplate[]
  prompts: PackPrompt[]
  checklists: PackChecklist[]
  connector_presets: PackConnectorPreset[]
  sandbox_profile: PackSandboxProfile | null
  example_routines: PackRoutineExample[]
}

/** One pack this build ships. */
export interface ShippedPack {
  id: string
  name: string
  version: string
  description: string
  installed: boolean
  /** Whether the signature was checked. A hub that omits this means a built-in pack. */
  signed?: boolean
  source: string
  content?: PackContent
}

/** One installed pack row. */
export interface InstalledPack {
  id: string
  pack_id: string
  name: string
  version: string
  source: string
  sha256: string
  /** Whether the signature was checked. A hub that omits this means "not checked". */
  signed?: boolean
  key_id: string
  state: string
  enabled: boolean
  installed_at: number
  approved_by: string | null
  approved_at: number | null
  content?: PackContent
}

/** What `GET /packs` answers. */
export interface PacksPage {
  packs: InstalledPack[]
  built_in: ShippedPack[]
}

/** One explicit act on a pack. Installing names a built-in; everything else names a row. */
export type PackAction =
  | { action: 'install'; pack: string }
  | { action: 'approve' | 'enable' | 'disable' | 'remove'; id: string }

/** What `POST /packs` answers. The sentence is the hub's own. */
export interface PackAnswer {
  pack?: InstalledPack
  removed?: string
  message: string
  packs: InstalledPack[]
}

/** The pack route, as a page uses it. */
export interface PacksClient {
  list(): Promise<PacksPage>
  act(action: PackAction): Promise<PackAnswer>
}

/** The options for the HTTP client. */
export interface HttpPacksClientOptions {
  baseUrl: string
  fetchImpl?: typeof fetch
}

/** A refusal that names the status the hub answered with. */
export class PackRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'PackRefused'
  }
}

/** Reads a JSON body, and does not lose the status when the body is not JSON. */
async function readJson(response: Response): Promise<unknown> {
  try {
    return await response.json()
  } catch {
    return null
  }
}

/** Pulls the hub's sentence out of an error body. */
function refusalMessage(body: unknown): string | null {
  if (body == null || typeof body !== 'object') {
    return null
  }
  const error = (body as { error?: unknown }).error
  if (error == null || typeof error !== 'object') {
    return null
  }
  const message = (error as { message?: unknown }).message
  return typeof message === 'string' && message !== '' ? message : null
}

/** Builds a client that reads and acts on the loopback pack route. */
export function createHttpPacksClient(options: HttpPacksClientOptions): PacksClient {
  const doFetch = options.fetchImpl ?? fetch
  const base = options.baseUrl.replace(/\/$/, '')
  return {
    async list() {
      const response = await doFetch(`${base}/packs`, { method: 'GET' })
      const body = await readJson(response)
      if (!response.ok) {
        throw new PackRefused(
          refusalMessage(body) ?? `The hub answered ${response.status} for /packs.`,
          response.status,
        )
      }
      return body as PacksPage
    },
    async act(action) {
      const response = await doFetch(`${base}/packs`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(action),
      })
      const body = await readJson(response)
      if (!response.ok) {
        throw new PackRefused(
          refusalMessage(body) ?? `The hub refused the ${action.action} with ${response.status}.`,
          response.status,
        )
      }
      return body as PackAnswer
    },
  }
}
