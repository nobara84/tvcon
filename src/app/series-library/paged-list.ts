/** One bounded backend page per request. Navigation invalidates in-flight responses. */
export class PagedList<T> {
  items: T[] = [];
  page = 0;
  loading = false;
  end = false;
  error = '';
  private generation = 0;
  private query?: (page: number) => Promise<T[]>;
  constructor(private key: (item: T) => string | number, private changed = () => {}) {}
  invalidate() {
    this.generation++;
    this.items = []; this.page = 0; this.loading = false; this.end = false; this.error = '';
    this.query = undefined;
    this.changed();
  }
  async reset(query: (page: number) => Promise<T[]>) {
    this.invalidate(); this.query = query;
    await this.load();
  }
  async load() {
    if (!this.query || this.loading || this.end) return;
    const generation = this.generation;
    const page = this.page + 1;
    this.loading = true; this.error = '';
    try {
      const batch = await this.query(page);
      if (generation !== this.generation) return;
      const seen = new Set(this.items.map(this.key));
      const unique = batch.filter(item => { const key = this.key(item); if (seen.has(key)) return false; seen.add(key); return true; });
      this.items = [...this.items, ...unique];
      this.page = page; this.end = batch.length < 36;
    } catch {
      if (generation === this.generation) this.error = 'Inhalte konnten nicht geladen werden. Bitte erneut versuchen.';
    } finally {
      if (generation === this.generation) { this.loading = false; this.changed(); }
    }
  }
}
