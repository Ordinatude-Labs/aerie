// JSDOM does not implement the browser observers that Vuetify uses.
class ResizeObserverStub {
  observe(): void {
    // Nothing observes a layout in these tests.
  }

  unobserve(): void {
    // Nothing observes a layout in these tests.
  }

  disconnect(): void {
    // Nothing observes a layout in these tests.
  }
}

Object.defineProperty(globalThis, 'ResizeObserver', {
  value: ResizeObserverStub,
  writable: true,
})

Object.defineProperty(globalThis, 'matchMedia', {
  value: (query: string) => ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }),
  writable: true,
})
