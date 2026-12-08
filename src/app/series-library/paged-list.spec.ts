import { PagedList } from './paged-list';
describe('backend-driven series pages', () => {
  it('loads first page, appends unique entries and stops at the end', async () => {
    const list = new PagedList<{id:number}>(item => item.id);
    const query = jasmine.createSpy().and.returnValues(Promise.resolve(Array.from({length:36},(_,id)=>({id}))),Promise.resolve([{id:35},{id:36},{id:36}]));
    await list.reset(query); expect(list.items.length).toBe(36); expect(list.page).toBe(1);
    await list.load(); expect(list.items.length).toBe(37); expect(list.end).toBeTrue();
    await list.load(); expect(query).toHaveBeenCalledTimes(2);
  });
  it('resets on category/search changes and discards stale success and error responses', async () => {
    const list = new PagedList<number>(item => item);
    let resolve!: (items:number[])=>void;
    const old = list.reset(() => new Promise(r=>resolve=r));
    await list.reset(async()=>[2]); resolve([1]); await old;
    expect(list.items).toEqual([2]); expect(list.loading).toBeFalse();
    let reject!: (error:unknown)=>void;
    const stale = list.reset(() => new Promise((_,r)=>reject=r));
    await list.reset(async()=>[3]); reject('old failure'); await stale;
    expect(list.items).toEqual([3]); expect(list.error).toBe('');
  });
  it('avoids overlapping requests and retries the failed page', async () => {
    const list = new PagedList<number>(item=>item);
    let reject!: (error:unknown)=>void;
    const query=jasmine.createSpy().and.returnValue(new Promise((_,r)=>reject=r));
    const loading=list.reset(query);
    await list.load(); expect(query).toHaveBeenCalledTimes(1);
    reject('failure'); await loading;
    expect(list.page).toBe(0); expect(list.error).not.toBe('');
    query.and.resolveTo([5]); await list.load();
    expect(query.calls.mostRecent().args[0]).toBe(1); expect(list.items).toEqual([5]);
  });
  it('invalidates outstanding results on disposal', async () => {
    const list=new PagedList<number>(item=>item);
    let resolve!: (items:number[])=>void;
    const pending=list.reset(()=>new Promise(r=>resolve=r));
    list.invalidate(); resolve([1]); await pending;
    expect(list.items).toEqual([]); expect(list.loading).toBeFalse();
  });
});
