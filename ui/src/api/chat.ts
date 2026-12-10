/** One message in a chat conversation. */
export interface ChatMessage {
  role: 'user' | 'assistant'
  content: string
}

/** The result of one chat send. */
export interface ChatSendResult {
  conversation: string
  reply: string
}

/**
 * The client that the chat view uses.
 *
 * The transport lands with the hub API. This module has no fetch call. Use the
 * mock in tests and in the storybook path.
 */
export interface ChatClient {
  send(prompt: string, conversation?: string): Promise<ChatSendResult>
  history(conversation: string): Promise<ChatMessage[]>
}

/** The options for the HTTP chat client. */
export interface HttpChatClientOptions {
  baseUrl: string
  token: string
  fetchImpl?: typeof fetch
}

/** One choice in an OpenAI-style chat completion response. */
interface CompletionChoice {
  message?: { content?: string }
}

/** The shape of the chat completion response that we read. */
interface CompletionResponse {
  id?: string
  choices?: CompletionChoice[]
}

/** The shape of an error body that we read. */
interface ErrorResponse {
  error?: { message?: string }
}

/**
 * Read the error message from a failed response.
 * A missing message falls back to the status line.
 */
async function failureOf(response: Response): Promise<Error> {
  if (response.status === 401) {
    return new Error('the API key was refused')
  }
  if (response.status === 413) {
    return new Error('the message is too large')
  }
  const body = await response.json().catch(() => null) as ErrorResponse | null
  const message = body?.error?.message ?? ''
  if (message !== '') {
    return new Error(message)
  }
  return new Error(`${response.status} ${response.statusText}`.trim())
}

/**
 * Create a chat client that talks to the hub chat API.
 * The token is passed in by the caller and is not stored here.
 */
export function createHttpChatClient(options: HttpChatClientOptions): ChatClient {
  const doFetch = options.fetchImpl ?? fetch
  const conversations = new Map<string, ChatMessage[]>()

  return {
    async send(prompt, conversation) {
      const response = await doFetch(`${options.baseUrl}/v1/chat/completions`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          'Authorization': `Bearer ${options.token}`,
        },
        body: JSON.stringify({
          model: 'aerie',
          messages: [{ role: 'user', content: prompt }],
        }),
      })
      if (!response.ok) {
        throw await failureOf(response)
      }
      const body = (await response.json()) as CompletionResponse
      const id = body.id ?? conversation ?? ''
      const reply = body.choices?.[0]?.message?.content ?? ''
      const messages = conversations.get(id) ?? []
      messages.push(
        { role: 'user', content: prompt },
        { role: 'assistant', content: reply },
      )
      conversations.set(id, messages)
      return { conversation: id, reply }
    },
    history(conversation) {
      return Promise.resolve([...(conversations.get(conversation) ?? [])])
    },
  }
}

/** The canned reply prefix that the mock client returns. */
const MOCK_REPLY_PREFIX = 'Mock reply: '

/**
 * Create a chat client that keeps every conversation in memory.
 * Use it in tests and when the hub API is not available.
 */
export function createMockChatClient(): ChatClient {
  const conversations = new Map<string, ChatMessage[]>()
  let sequence = 0

  return {
    send(prompt, conversation) {
      let id = conversation
      if (id == null) {
        sequence += 1
        id = `mock-${sequence}`
      }
      const messages = conversations.get(id) ?? []
      const reply = `${MOCK_REPLY_PREFIX}${prompt}`
      messages.push(
        { role: 'user', content: prompt },
        { role: 'assistant', content: reply },
      )
      conversations.set(id, messages)
      return Promise.resolve({ conversation: id, reply })
    },
    history(conversation) {
      return Promise.resolve([...(conversations.get(conversation) ?? [])])
    },
  }
}
