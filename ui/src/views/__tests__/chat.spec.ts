import { describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { VBtn } from 'vuetify/components'
import ChatView from '../ChatView.vue'
import { vuetify } from '../../plugins/vuetify'
import { createHttpChatClient, createMockChatClient } from '../../api/chat'
import { setApiToken } from '../../api/config'
import type { ChatClient, ChatSendResult } from '../../api/chat'

interface DeferredSend {
  promise: Promise<ChatSendResult>
  resolve: (value: ChatSendResult) => void
}

function deferredSend(): DeferredSend {
  const pending: { resolve?: (value: ChatSendResult) => void } = {}
  const promise = new Promise<ChatSendResult>((resolve) => {
    pending.resolve = resolve
  })
  return {
    promise,
    resolve: (value) => {
      pending.resolve?.(value)
    },
  }
}

function fakeClient(send: ChatClient['send']): ChatClient {
  return {
    send,
    history: () => Promise.resolve([]),
  }
}

function mountView(client: ChatClient): ReturnType<typeof mount> {
  return mount(ChatView, {
    props: { client },
    global: { plugins: [vuetify] },
  })
}

async function sendPrompt(
  wrapper: ReturnType<typeof mount>,
  text: string,
): Promise<void> {
  await wrapper.get('[data-testid="prompt"] textarea').setValue(text)
  await wrapper.get('[data-testid="send"]').trigger('click')
  await flushPromises()
}

describe('ChatView', () => {
  it('appends the question and shows the reply', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockResolvedValue({ conversation: 'c1', reply: 'Hello back' })
    const wrapper = mountView(fakeClient(send))

    await sendPrompt(wrapper, 'Hello')

    expect(wrapper.text()).toContain('Hello')
    expect(wrapper.text()).toContain('Hello back')
  })

  it('disables the send button while a reply is in flight', async () => {
    const pending = deferredSend()
    const send = vi.fn<ChatClient['send']>()
    send.mockReturnValue(pending.promise)
    const wrapper = mountView(fakeClient(send))

    await wrapper.get('[data-testid="prompt"] textarea').setValue('Wait')
    await wrapper.get('[data-testid="send"]').trigger('click')
    await flushPromises()

    expect(wrapper.getComponent(VBtn).props('disabled')).toBe(true)

    pending.resolve({ conversation: 'c1', reply: 'Done' })
    await flushPromises()

    expect(wrapper.getComponent(VBtn).props('disabled')).toBe(false)
  })

  it('shows the failure text when the client rejects', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockRejectedValue(new Error('hub offline'))
    const wrapper = mountView(fakeClient(send))

    await sendPrompt(wrapper, 'Hello')

    expect(wrapper.get('[data-testid="error"]').text()).toContain('hub offline')
  })

  it('reuses the conversation id from the first reply', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockResolvedValueOnce({ conversation: 'c1', reply: 'First' })
    send.mockResolvedValueOnce({ conversation: 'c1', reply: 'Second' })
    const wrapper = mountView(fakeClient(send))

    await sendPrompt(wrapper, 'One')
    await sendPrompt(wrapper, 'Two')

    expect(send).toHaveBeenNthCalledWith(1, 'One', undefined)
    expect(send).toHaveBeenNthCalledWith(2, 'Two', 'c1')
  })

  it('sends on Ctrl+Enter', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockResolvedValue({ conversation: 'c1', reply: 'Sent' })
    const wrapper = mountView(fakeClient(send))
    const prompt = wrapper.get('[data-testid="prompt"] textarea')

    await prompt.setValue('Shortcut')
    await prompt.trigger('keydown', { key: 'Enter', ctrlKey: true })
    await flushPromises()

    expect(send).toHaveBeenCalledTimes(1)
    expect(send).toHaveBeenCalledWith('Shortcut', undefined)
  })

  it('keeps the mock conversation in memory', async () => {
    const client = createMockChatClient()

    const first = await client.send('Hi')
    const second = await client.send('Again', first.conversation)
    const messages = await client.history(first.conversation)

    expect(second.conversation).toBe(first.conversation)
    expect(second.reply).toContain('Again')
    expect(messages).toHaveLength(4)
  })
})

describe('createHttpChatClient', () => {
  function clientWith(fetchImpl: typeof fetch): ChatClient {
    return createHttpChatClient({
      baseUrl: 'https://hub.example',
      token: 'secret-token',
      fetchImpl,
    })
  }

  it('maps 401 to a refused key message', async () => {
    const fetchImpl = vi.fn<typeof fetch>()
    fetchImpl.mockResolvedValue(new Response('{}', { status: 401 }))
    const client = clientWith(fetchImpl)

    await expect(client.send('Hello')).rejects.toThrow('the API key was refused')
  })

  it('maps 413 to a too large message', async () => {
    const fetchImpl = vi.fn<typeof fetch>()
    fetchImpl.mockResolvedValue(new Response('{}', { status: 413 }))
    const client = clientWith(fetchImpl)

    await expect(client.send('Hello')).rejects.toThrow('the message is too large')
  })

  it('uses the error message from the body for other failures', async () => {
    const fetchImpl = vi.fn<typeof fetch>()
    fetchImpl.mockResolvedValue(
      new Response(JSON.stringify({ error: { message: 'hub is down' } }), { status: 503 }),
    )
    const client = clientWith(fetchImpl)

    await expect(client.send('Hello')).rejects.toThrow('hub is down')
  })

  it('returns the response id as the conversation', async () => {
    const fetchImpl = vi.fn<typeof fetch>()
    fetchImpl.mockResolvedValue(
      new Response(
        JSON.stringify({
          id: 'chat-42',
          choices: [{ message: { content: 'Hi there' } }],
        }),
        { status: 200 },
      ),
    )
    const client = clientWith(fetchImpl)

    const result = await client.send('Hello')

    expect(result).toEqual({ conversation: 'chat-42', reply: 'Hi there' })
  })

  it('sends the bearer header to the completions path', async () => {
    const fetchImpl = vi.fn<typeof fetch>()
    fetchImpl.mockResolvedValue(
      new Response(
        JSON.stringify({ id: 'c1', choices: [{ message: { content: 'ok' } }] }),
        { status: 200 },
      ),
    )
    const client = clientWith(fetchImpl)

    await client.send('Hello')

    const [url, init] = fetchImpl.mock.calls[0] ?? []
    expect(url).toBe('https://hub.example/v1/chat/completions')
    expect(init?.method).toBe('POST')
    expect((init?.headers as Record<string, string>)?.Authorization).toBe('Bearer secret-token')
  })
})

describe('ChatView against the hub API', () => {
  it('asks for the key, and the request carries it once supplied', async () => {
    vi.stubEnv('VITE_AERIE_API', 'http://hub.test')
    const seen: RequestInit[] = []
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init?: RequestInit) => {
      seen.push(init ?? {})
      return new Response(
        JSON.stringify({ id: 'conv-1', choices: [{ message: { content: 'pong' } }] }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      )
    }))

    const wrapper = mount(ChatView, { global: { plugins: [vuetify] } })
    expect(wrapper.find('[data-testid="token-row"]').exists()).toBe(true)

    await wrapper.get('[data-testid="token"] input').setValue('hub-key')
    await wrapper.get('[data-testid="sign-in"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="token-row"]').exists()).toBe(false)

    await sendPrompt(wrapper, 'ping')
    expect(wrapper.text()).toContain('pong')
    const headers = seen[0]?.headers as Record<string, string>
    expect(headers.Authorization).toBe('Bearer hub-key')

    setApiToken('')
    vi.unstubAllEnvs()
    vi.unstubAllGlobals()
  })
})
