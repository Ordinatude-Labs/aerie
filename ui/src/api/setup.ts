/**
 * The first-run route.
 *
 * It is the one route that works before the hub has an account, so it has no API key: the
 * `X-Aerie-Setup-Token` that the hub prints when it starts is what proves the person filling the
 * form in is the person who can read the hub's terminal.
 */

/** What the hub says about itself. */
export interface SetupStatus {
  /** True while there is no owner and the wizard is the way in. */
  needs_setup: boolean
  /** True when the hub has an owner, in which case the wizard is closed. */
  has_owner: boolean
  /** True when an installation model provider exists. */
  has_provider: boolean
}

/** The provider the wizard may add. */
export interface SetupProvider {
  name: string
  kind: string
  base_url: string
  models: string[]
  api_key: string
}

/** The first run, as the route takes it. */
export interface SetupRequest {
  owner: string
  password: string
  workspace?: string
  provider?: SetupProvider
}

/** The header that carries the token. */
export const SETUP_TOKEN_HEADER = 'X-Aerie-Setup-Token'

/** A refusal that names the status the hub answered with. */
export class SetupRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'SetupRefused'
  }
}

/** Reads the status of the first-run route. */
export async function setupStatus(baseUrl: string, fetchImpl: typeof fetch = fetch): Promise<SetupStatus> {
  const response = await fetchImpl(`${baseUrl}/setup`)
  if (!response.ok) {
    throw new SetupRefused('The hub refused the setup read.', response.status)
  }
  return (await response.json()) as SetupStatus
}

/** Completes the first run. */
export async function completeSetup(
  baseUrl: string,
  request: SetupRequest,
  token: string,
  fetchImpl: typeof fetch = fetch,
): Promise<void> {
  const response = await fetchImpl(`${baseUrl}/setup`, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      [SETUP_TOKEN_HEADER]: token,
    },
    body: JSON.stringify(request),
  })
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as {
      error?: { message?: string }
    }
    throw new SetupRefused(
      body.error?.message ?? 'The hub refused the first run.',
      response.status,
    )
  }
}
