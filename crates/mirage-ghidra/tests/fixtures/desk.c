#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <shlobj.h>
#include <stdlib.h>
#include <stdio.h>
struct job { HWND window; DWORD count; WCHAR path[260]; };
static struct job g_job;
static int by_size(const void *a, const void *b) {
  const WIN32_FIND_DATAW *x = a, *y = b;
  return (int)(x->nFileSizeLow - y->nFileSizeLow);
}
__attribute__((noinline)) DWORD save(const WCHAR *path, const void *data, DWORD size) {
  HANDLE file = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
  if (file == INVALID_HANDLE_VALUE) return GetLastError();
  DWORD written = 0;
  if (!WriteFile(file, data, size, &written, NULL) || written != size) { CloseHandle(file); return ERROR_WRITE_FAULT; }
  CloseHandle(file);
  return 0;
}
static DWORD WINAPI worker(LPVOID param) {
  struct job *job = param;
  WIN32_FIND_DATAW *all = VirtualAlloc(NULL, 64 * sizeof *all, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
  WIN32_FIND_DATAW found;
  HANDLE search = FindFirstFileW(job->path, &found);
  if (search != INVALID_HANDLE_VALUE) {
    do { if (job->count < 64) all[job->count++] = found; } while (FindNextFileW(search, &found));
    FindClose(search);
  }
  qsort(all, job->count, sizeof *all, by_size);
  PostMessageW(job->window, WM_APP + 1, job->count, (LPARAM)all);
  return 0;
}
__attribute__((noinline)) HRESULT make_link(const WCHAR *target, const WCHAR *path) {
  IShellLinkW *link; IPersistFile *file;
  HRESULT hr = CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW, (void **)&link);
  if (FAILED(hr)) return hr;
  IShellLinkW_SetPath(link, target);
  hr = IShellLinkW_QueryInterface(link, &IID_IPersistFile, (void **)&file);
  if (SUCCEEDED(hr)) { hr = IPersistFile_Save(file, path, TRUE); IPersistFile_Release(file); }
  IShellLinkW_Release(link);
  return hr;
}
static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM wp, LPARAM lp) {
  PAINTSTRUCT ps; RECT rect;
  switch (message) {
  case WM_CREATE: g_job.window = window; CreateThread(NULL, 0, worker, &g_job, 0, NULL); return 0;
  case WM_PAINT: {
    HDC dc = BeginPaint(window, &ps);
    GetClientRect(window, &rect);
    DrawTextW(dc, g_job.path, -1, &rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    EndPaint(window, &ps);
    return 0; }
  case WM_KEYDOWN: if (wp == VK_ESCAPE) DestroyWindow(window); return 0;
  case WM_DESTROY: PostQuitMessage(0); return 0;
  }
  return DefWindowProcW(window, message, wp, lp);
}
int WINAPI wWinMain(HINSTANCE instance, HINSTANCE prev, LPWSTR line, int show) {
  WNDCLASSEXW wc = { sizeof wc };
  MSG msg;
  wc.style = CS_HREDRAW | CS_VREDRAW;
  wc.lpfnWndProc = window_proc;
  wc.hInstance = instance;
  wc.hCursor = LoadCursorW(NULL, IDC_ARROW);
  wc.lpszClassName = L"Desk";
  if (!RegisterClassExW(&wc)) return 1;
  CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
  if (line && *line) save(line, L"desk", 8), make_link(line, L"desk.lnk");
  lstrcpyW(g_job.path, L"C:\\Windows\\*");
  HWND window = CreateWindowExW(0, wc.lpszClassName, L"Desk", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 640, 480, NULL, NULL, instance, NULL);
  ShowWindow(window, show);
  while (GetMessageW(&msg, NULL, 0, 0) > 0) { TranslateMessage(&msg); DispatchMessageW(&msg); }
  CoUninitialize();
  return (int)msg.wParam;
}
