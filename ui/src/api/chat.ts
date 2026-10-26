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
      messages.push({ role: 'user', content: prompt })
      messages.push({ role: 'assistant', content: reply })
      conversations.set(id, messages)
      return Promise.resolve({ conversation: id, reply })
    },
    history(conversation) {
      return Promise.resolve([...(conversations.get(conversation) ?? [])])
    },
  }
}
