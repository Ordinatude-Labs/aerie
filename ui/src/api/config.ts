/** The API settings that the chat view uses. */
export interface ApiConfig {
  baseUrl: string
  token: string
}

/** The token lives in memory only. A token in local storage is readable by any script on the page. */
let memoryToken = ''

/** Set the API token for this page load. The value is not persisted. */
export function setApiToken(token: string): void {
  memoryToken = token
}

/** Read the API settings. The base URL comes from the build environment. */
export function apiConfig(): ApiConfig {
  return {
    baseUrl: import.meta.env.VITE_AERIE_API ?? '',
    token: memoryToken,
  }
}
