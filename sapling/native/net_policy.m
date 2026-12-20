#import "sapling_bridge.h"

#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#import <os/lock.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <sys/socket.h>

static const NSUInteger kMaxHTTPRedirectHops = 5;
static const NSUInteger kMaxPreallocBytes = 256UL * 1024UL;

static os_unfair_lock gFetcherHookLock = OS_UNFAIR_LOCK_INIT;
static SPLControlledHTTPFetchFn gFetchHook = NULL;
static SPLControlledHTTPFreeFn gFreeHook = NULL;

static NSString *NormalizeHostString(NSString *rawHost) {
  if (rawHost.length == 0) {
    return @"";
  }
  NSString *host = rawHost;
  if ([host hasPrefix:@"["] && [host hasSuffix:@"]"] && host.length >= 2) {
    host = [host substringWithRange:NSMakeRange(1, host.length - 2)];
  }
  while ([host hasSuffix:@"."]) {
    host = [host substringToIndex:host.length - 1];
  }
  return host.lowercaseString;
}

static BOOL HostContainsUnsafeChars(NSString *host) {
  for (NSUInteger i = 0; i < host.length; i++) {
    unichar c = [host characterAtIndex:i];
    if (c <= 0x20U || c == 0x7FU || c == '@' || c == '\\' || c == '/' || c == '?' || c == '#' ||
        c == '%') {
      return YES;
    }
  }
  return NO;
}

static BOOL HasDomainLabelSuffix(NSString *domain, NSString *suffix) {
  if ([domain isEqualToString:suffix]) {
    return YES;
  }
  NSString *dotSuffix = [@"." stringByAppendingString:suffix];
  return [domain hasSuffix:dotSuffix];
}

static BOOL IsDisallowedDomain(NSString *host) {
  return host.length == 0 || HasDomainLabelSuffix(host, @"localhost") ||
         HasDomainLabelSuffix(host, @"local") || HasDomainLabelSuffix(host, @"internal") ||
         HasDomainLabelSuffix(host, @"arpa");
}

static BOOL IsDisallowedIPv4(struct in_addr addr, BOOL allowLiteralLoopback) {
  uint32_t hostOrder = ntohl(addr.s_addr);
  uint8_t o0 = (uint8_t)(hostOrder >> 24);
  uint8_t o1 = (uint8_t)((hostOrder >> 16) & 0xFFU);
  uint8_t o2 = (uint8_t)((hostOrder >> 8) & 0xFFU);
  uint8_t o3 = (uint8_t)(hostOrder & 0xFFU);
  if (allowLiteralLoopback && o0 == 127 && o1 == 0 && o2 == 0 && o3 == 1) {
    return NO;
  }
  if (o0 == 0 || o0 == 10 || o0 == 127 || o0 >= 224) {
    return YES;
  }
  if (o0 == 100 && (o1 & 0xC0U) == 64) {
    return YES;
  }
  if (o0 == 169 && o1 == 254) {
    return YES;
  }
  if (o0 == 172 && o1 >= 16 && o1 <= 31) {
    return YES;
  }
  if (o0 == 192 && o1 == 0 && (o2 == 0 || o2 == 2)) {
    return YES;
  }
  if (o0 == 192 && o1 == 168) {
    return YES;
  }
  if (o0 == 198 && (o1 == 18 || o1 == 19)) {
    return YES;
  }
  if (o0 == 198 && o1 == 51 && o2 == 100) {
    return YES;
  }
  if (o0 == 203 && o1 == 0 && o2 == 113) {
    return YES;
  }
  return NO;
}

static struct in_addr EmbeddedIPv4FromBytes(const uint8_t *bytes) {
  struct in_addr v4;
  memcpy(&v4.s_addr, bytes, sizeof(v4.s_addr));
  return v4;
}

static BOOL IsDisallowedIPv6(struct in6_addr addr, BOOL allowLiteralLoopback) {
  const uint8_t *o = addr.s6_addr;
  BOOL isLoopback = IN6_IS_ADDR_LOOPBACK(&addr) != 0;
  if (allowLiteralLoopback && isLoopback) {
    return NO;
  }
  if (IN6_IS_ADDR_UNSPECIFIED(&addr) != 0 || isLoopback || IN6_IS_ADDR_MULTICAST(&addr) != 0 ||
      IN6_IS_ADDR_LINKLOCAL(&addr) != 0 || IN6_IS_ADDR_SITELOCAL(&addr) != 0) {
    return YES;
  }
  if (IN6_IS_ADDR_V4MAPPED(&addr) != 0 || IN6_IS_ADDR_V4COMPAT(&addr) != 0) {
    return IsDisallowedIPv4(EmbeddedIPv4FromBytes(o + 12), NO);
  }
  uint16_t s0 = (uint16_t)(((uint16_t)o[0] << 8) | o[1]);
  uint16_t s1 = (uint16_t)(((uint16_t)o[2] << 8) | o[3]);
  uint16_t s2 = (uint16_t)(((uint16_t)o[4] << 8) | o[5]);
  uint16_t s3 = (uint16_t)(((uint16_t)o[6] << 8) | o[7]);
  uint16_t s4 = (uint16_t)(((uint16_t)o[8] << 8) | o[9]);
  uint16_t s5 = (uint16_t)(((uint16_t)o[10] << 8) | o[11]);

  if ((o[0] & 0xFEU) == 0xFCU) {
    return YES;
  }
  if (s0 == 0x2001U && (s1 == 0x0DB8U || s1 == 0U)) {
    return YES;
  }
  if (s0 == 0x0100U && s1 == 0U && s2 == 0U && s3 == 0U) {
    return YES;
  }
  if (s0 == 0x0064U && s1 == 0xFF9BU && s2 == 0x0001U) {
    return YES;
  }
  if (s0 == 0x2002U) {
    return IsDisallowedIPv4(EmbeddedIPv4FromBytes(o + 2), NO);
  }
  if (s0 == 0x0064U && s1 == 0xFF9BU && s2 == 0U && s3 == 0U && s4 == 0U && s5 == 0U) {
    return IsDisallowedIPv4(EmbeddedIPv4FromBytes(o + 12), NO);
  }
  return NO;
}

BOOL SPLValidateRemoteHTTPURL(NSURL *url, BOOL allowDebugLoopback) {
  if (url == nil) {
    return NO;
  }
  NSString *scheme = url.scheme.lowercaseString;
  if (![scheme isEqualToString:@"http"] && ![scheme isEqualToString:@"https"]) {
    return NO;
  }
  NSURLComponents *comps = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO];
  if (comps == nil || comps.user != nil || comps.password != nil ||
      comps.percentEncodedUser != nil || comps.percentEncodedPassword != nil || url.user != nil ||
      url.password != nil) {
    return NO;
  }
  NSString *rawHost = url.host;
  if (rawHost.length == 0 || comps.host.length == 0 || HostContainsUnsafeChars(rawHost)) {
    return NO;
  }
  NSString *host = NormalizeHostString(rawHost);
  if (IsDisallowedDomain(host)) {
    return NO;
  }
  const char *hostCStr = host.UTF8String;
  if (hostCStr == NULL || hostCStr[0] == '\0') {
    return NO;
  }

#if !defined(NARRA_RELEASE) && !defined(NDEBUG)
  BOOL allowDebug = allowDebugLoopback;
#else
  (void)allowDebugLoopback;
  BOOL allowDebug = NO;
#endif

  struct in_addr v4Addr;
  if (inet_pton(AF_INET, hostCStr, &v4Addr) == 1) {
    char canonical[INET_ADDRSTRLEN];
    if (inet_ntop(AF_INET, &v4Addr, canonical, sizeof(canonical)) == NULL ||
        strcmp(hostCStr, canonical) != 0) {
      return NO;
    }
    BOOL allowLoopback = allowDebug && [host isEqualToString:@"127.0.0.1"];
    return !IsDisallowedIPv4(v4Addr, allowLoopback);
  }
  // Reject octal/hex/shorthand IPv4 forms before getaddrinfo
  if (inet_aton(hostCStr, &v4Addr) != 0) {
    return NO;
  }
  struct in6_addr v6Addr;
  if (inet_pton(AF_INET6, hostCStr, &v6Addr) == 1) {
    BOOL allowLoopback = allowDebug && (IN6_IS_ADDR_LOOPBACK(&v6Addr) != 0);
    return !IsDisallowedIPv6(v6Addr, allowLoopback);
  }

  struct addrinfo hints;
  memset(&hints, 0, sizeof(hints));
  hints.ai_family = AF_UNSPEC;
  hints.ai_socktype = SOCK_STREAM;
  struct addrinfo *res = NULL;
  if (getaddrinfo(hostCStr, NULL, &hints, &res) != 0 || res == NULL) {
    if (res != NULL) {
      freeaddrinfo(res);
    }
    return NO;
  }
  BOOL allowed = NO;
  for (struct addrinfo *cur = res; cur != NULL; cur = cur->ai_next) {
    if (cur->ai_addr == NULL) {
      allowed = NO;
      break;
    }
    if (cur->ai_family == AF_INET && cur->ai_addrlen >= sizeof(struct sockaddr_in)) {
      struct sockaddr_in sin;
      memcpy(&sin, cur->ai_addr, sizeof(sin));
      if (IsDisallowedIPv4(sin.sin_addr, NO)) {
        allowed = NO;
        break;
      }
      allowed = YES;
    } else if (cur->ai_family == AF_INET6 && cur->ai_addrlen >= sizeof(struct sockaddr_in6)) {
      struct sockaddr_in6 sin6;
      memcpy(&sin6, cur->ai_addr, sizeof(sin6));
      if (IsDisallowedIPv6(sin6.sin6_addr, NO)) {
        allowed = NO;
        break;
      }
      allowed = YES;
    } else {
      allowed = NO;
      break;
    }
  }
  freeaddrinfo(res);
  return allowed;
}

static uint16_t EffectivePortForURL(NSURL *url, NSString *lowerScheme) {
  if (url.port != nil) {
    return url.port.unsignedShortValue;
  }
  return [lowerScheme isEqualToString:@"https"] ? 443 : 80;
}

static BOOL IsSameHTTPOrigin(NSURL *a, NSURL *b) {
  if (a == nil || b == nil) {
    return NO;
  }
  NSString *schemeA = a.scheme.lowercaseString;
  NSString *schemeB = b.scheme.lowercaseString;
  if (schemeA.length == 0 || ![schemeA isEqualToString:schemeB]) {
    return NO;
  }
  NSString *hostA = NormalizeHostString(a.host);
  NSString *hostB = NormalizeHostString(b.host);
  if (hostA.length == 0 || ![hostA isEqualToString:hostB]) {
    return NO;
  }
  return EffectivePortForURL(a, schemeA) == EffectivePortForURL(b, schemeB);
}

static BOOL IsCrossOriginStrippedHeader(NSString *name) {
  return [name caseInsensitiveCompare:@"Authorization"] == NSOrderedSame ||
         [name caseInsensitiveCompare:@"Proxy-Authorization"] == NSOrderedSame ||
         [name caseInsensitiveCompare:@"Cookie"] == NSOrderedSame;
}

NSURLRequest *SPLValidateHTTPRedirect(NSURL *currentURL, NSURLRequest *newRequest,
                                      NSUInteger priorHops) {
  if (priorHops >= kMaxHTTPRedirectHops || newRequest == nil) {
    return nil;
  }
  if (!SPLValidateRemoteHTTPURL(newRequest.URL, NO)) {
    return nil;
  }
  if (IsSameHTTPOrigin(currentURL, newRequest.URL)) {
    return newRequest;
  }
  NSMutableURLRequest *sanitized = [newRequest mutableCopy];
  sanitized.HTTPShouldHandleCookies = NO;
  NSArray<NSString *> *headerKeys = sanitized.allHTTPHeaderFields.allKeys;
  for (NSString *key in headerKeys) {
    if (IsCrossOriginStrippedHeader(key)) {
      [sanitized setValue:nil forHTTPHeaderField:key];
    }
  }
  return sanitized;
}

@interface SaplingControlledHTTPTask : NSObject {
 @public
  os_unfair_lock _lock;
  _Atomic bool _cancelled;
}
@property(nonatomic, assign) NSUInteger maxBytes;
@property(nonatomic, assign) NSUInteger redirectCount;
@property(nonatomic, assign) BOOL rejected;
@property(nonatomic, strong) NSMutableData *buffer;
@property(nonatomic, strong) NSURLSessionDataTask *sessionTask;
@property(nonatomic, strong) NSBlockOperation *operation;
@property(nonatomic, copy) void (^completion)(NSData *data);
- (BOOL)isCancelled;
- (void)cancel;
- (void)finishWithData:(NSData *)data;
@end

@implementation SaplingControlledHTTPTask
- (instancetype)initWithMaxBytes:(NSUInteger)maxBytes
                      completion:(void (^)(NSData *data))completion {
  self = [super init];
  if (self != nil) {
    _lock = OS_UNFAIR_LOCK_INIT;
    atomic_init(&_cancelled, false);
    _maxBytes = maxBytes;
    _completion = [completion copy];
  }
  return self;
}

- (BOOL)isCancelled {
  return atomic_load(&_cancelled);
}

- (void)cancel {
  os_unfair_lock_lock(&_lock);
  bool already = atomic_exchange(&_cancelled, true);
  NSURLSessionDataTask *sTask = _sessionTask;
  _sessionTask = nil;
  NSBlockOperation *op = _operation;
  _operation = nil;
  _completion = nil;
  _buffer = nil;
  os_unfair_lock_unlock(&_lock);
  if (already) {
    return;
  }
  [sTask cancel];
  [op cancel];
}

- (void)finishWithData:(NSData *)data {
  os_unfair_lock_lock(&_lock);
  bool cancelled = atomic_load(&_cancelled);
  void (^comp)(NSData *) = _completion;
  _completion = nil;
  _sessionTask = nil;
  _operation = nil;
  _buffer = nil;
  os_unfair_lock_unlock(&_lock);
  if (!cancelled && comp != nil) {
    comp(data);
  }
}
@end

@interface SaplingControlledHTTPClient : NSObject <NSURLSessionDataDelegate> {
  os_unfair_lock _lock;
}
@property(nonatomic, strong) NSURLSession *session;
@property(nonatomic, strong) NSOperationQueue *delegateQueue;
@property(nonatomic, strong) NSOperationQueue *workQueue;
@property(nonatomic, strong) NSMutableDictionary<NSNumber *, SaplingControlledHTTPTask *> *tasks;
+ (instancetype)shared;
- (SaplingControlledHTTPTask *)fetchURL:(NSURL *)url
                               maxBytes:(NSUInteger)maxBytes
                             completion:(void (^)(NSData *data))completion;
@end

@implementation SaplingControlledHTTPClient
+ (instancetype)shared {
  static SaplingControlledHTTPClient *instance = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    instance = [[SaplingControlledHTTPClient alloc] init];
  });
  return instance;
}

- (instancetype)init {
  self = [super init];
  if (self != nil) {
    _lock = OS_UNFAIR_LOCK_INIT;
    _tasks = [[NSMutableDictionary alloc] init];
    _delegateQueue = [[NSOperationQueue alloc] init];
    _delegateQueue.maxConcurrentOperationCount = 1;
    _workQueue = [[NSOperationQueue alloc] init];
    _workQueue.maxConcurrentOperationCount = 8;
    _workQueue.qualityOfService = NSQualityOfServiceUtility;

    NSURLSessionConfiguration *cfg = [NSURLSessionConfiguration ephemeralSessionConfiguration];
    cfg.timeoutIntervalForRequest = 15.0;
    cfg.timeoutIntervalForResource = 30.0;
    cfg.HTTPMaximumConnectionsPerHost = 6;
    cfg.HTTPShouldSetCookies = NO;
    cfg.HTTPCookieStorage = nil;
    cfg.URLCache = nil;
    cfg.URLCredentialStorage = nil;
    _session = [NSURLSession sessionWithConfiguration:cfg
                                             delegate:self
                                        delegateQueue:_delegateQueue];
  }
  return self;
}

- (void)runHookFetch:(SPLControlledHTTPFetchFn)fetchHook
              freeFn:(SPLControlledHTTPFreeFn)freeHook
                 url:(NSURL *)url
                task:(SaplingControlledHTTPTask *)task
            maxBytes:(NSUInteger)maxBytes {
  const char *urlCStr = url.absoluteString.UTF8String;
  if (urlCStr == NULL) {
    [task finishWithData:nil];
    return;
  }
  uint8_t *outPtr = NULL;
  size_t outLen = 0;
  bool ok = fetchHook(urlCStr, (size_t)maxBytes, &outPtr, &outLen);
  if ([task isCancelled]) {
    if (outPtr != NULL) {
      freeHook(outPtr, outLen);
    }
    return;
  }
  NSData *data = nil;
  if (ok && outPtr != NULL && outLen > 0 && outLen <= (size_t)maxBytes) {
    data = [NSData dataWithBytes:outPtr length:(NSUInteger)outLen];
  }
  if (outPtr != NULL) {
    freeHook(outPtr, outLen);
  }
  [task finishWithData:data];
}

- (SaplingControlledHTTPTask *)fetchURL:(NSURL *)url
                               maxBytes:(NSUInteger)maxBytes
                             completion:(void (^)(NSData *data))completion {
  if (completion == nil) {
    return nil;
  }
  SaplingControlledHTTPTask *task = [[SaplingControlledHTTPTask alloc] initWithMaxBytes:maxBytes
                                                                             completion:completion];
  __weak SaplingControlledHTTPClient *weakSelf = self;
  NSBlockOperation *op = [NSBlockOperation blockOperationWithBlock:^{
    @autoreleasepool {
      SaplingControlledHTTPClient *strongSelf = weakSelf;
      if (strongSelf == nil || [task isCancelled]) {
        return;
      }
      if (maxBytes == 0 || !SPLValidateRemoteHTTPURL(url, YES)) {
        [task finishWithData:nil];
        return;
      }
      if ([task isCancelled]) {
        return;
      }

      os_unfair_lock_lock(&gFetcherHookLock);
      SPLControlledHTTPFetchFn fetchHook = gFetchHook;
      SPLControlledHTTPFreeFn freeHook = gFreeHook;
      os_unfair_lock_unlock(&gFetcherHookLock);

      if (fetchHook != NULL && freeHook != NULL) {
        [strongSelf runHookFetch:fetchHook freeFn:freeHook url:url task:task maxBytes:maxBytes];
        return;
      }

      NSMutableURLRequest *req = [NSMutableURLRequest requestWithURL:url];
      req.HTTPShouldHandleCookies = NO;
      NSURLSessionDataTask *sTask = [strongSelf.session dataTaskWithRequest:req];
      NSNumber *taskId = @(sTask.taskIdentifier);

      os_unfair_lock_lock(&strongSelf->_lock);
      strongSelf.tasks[taskId] = task;
      os_unfair_lock_unlock(&strongSelf->_lock);

      os_unfair_lock_lock(&task->_lock);
      BOOL cancelled = [task isCancelled];
      if (!cancelled) {
        task.sessionTask = sTask;
        task.operation = nil;
      }
      os_unfair_lock_unlock(&task->_lock);

      if (cancelled) {
        os_unfair_lock_lock(&strongSelf->_lock);
        [strongSelf.tasks removeObjectForKey:taskId];
        os_unfair_lock_unlock(&strongSelf->_lock);
        [sTask cancel];
        return;
      }
      [sTask resume];
    }
  }];

  os_unfair_lock_lock(&task->_lock);
  task.operation = op;
  os_unfair_lock_unlock(&task->_lock);
  [self.workQueue addOperation:op];
  return task;
}

- (SaplingControlledHTTPTask *)lookupTask:(NSURLSessionTask *)sessionTask {
  NSNumber *key = @(sessionTask.taskIdentifier);
  os_unfair_lock_lock(&_lock);
  SaplingControlledHTTPTask *task = _tasks[key];
  os_unfair_lock_unlock(&_lock);
  return task;
}

- (void)URLSession:(NSURLSession *)session
                          task:(NSURLSessionTask *)sessionTask
    willPerformHTTPRedirection:(NSHTTPURLResponse *)response
                    newRequest:(NSURLRequest *)request
             completionHandler:(void (^)(NSURLRequest *))completionHandler {
  (void)session;
  SaplingControlledHTTPTask *task = [self lookupTask:sessionTask];
  if (task == nil || [task isCancelled]) {
    completionHandler(nil);
    [sessionTask cancel];
    return;
  }
  NSURL *currentURL =
      sessionTask.currentRequest.URL != nil ? sessionTask.currentRequest.URL : response.URL;
  os_unfair_lock_lock(&task->_lock);
  NSUInteger priorHops = task.redirectCount;
  os_unfair_lock_unlock(&task->_lock);

  dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
    @autoreleasepool {
      if ([task isCancelled]) {
        completionHandler(nil);
        [sessionTask cancel];
        return;
      }
      NSURLRequest *validated = SPLValidateHTTPRedirect(currentURL, request, priorHops);
      if (validated == nil) {
        os_unfair_lock_lock(&task->_lock);
        task.rejected = YES;
        os_unfair_lock_unlock(&task->_lock);
        completionHandler(nil);
        [sessionTask cancel];
        return;
      }
      os_unfair_lock_lock(&task->_lock);
      task.redirectCount = priorHops + 1;
      os_unfair_lock_unlock(&task->_lock);
      completionHandler(validated);
    }
  });
}

- (void)URLSession:(NSURLSession *)session
              dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveResponse:(NSURLResponse *)response
     completionHandler:(void (^)(NSURLSessionResponseDisposition))completionHandler {
  (void)session;
  SaplingControlledHTTPTask *task = [self lookupTask:dataTask];
  if (task == nil || [task isCancelled] || ![response isKindOfClass:[NSHTTPURLResponse class]]) {
    completionHandler(NSURLSessionResponseCancel);
    return;
  }
  NSHTTPURLResponse *http = (NSHTTPURLResponse *)response;
  int64_t expected = response.expectedContentLength;
  os_unfair_lock_lock(&task->_lock);
  BOOL rejected = task.rejected;
  NSUInteger maxBytes = task.maxBytes;
  if (!rejected && http.statusCode >= 200 && http.statusCode < 300 &&
      expected <= (int64_t)maxBytes) {
    NSUInteger expBytes = expected > 0 ? (NSUInteger)expected : 0;
    NSUInteger cap = expBytes < kMaxPreallocBytes ? expBytes : kMaxPreallocBytes;
    task.buffer = [NSMutableData dataWithCapacity:cap];
    os_unfair_lock_unlock(&task->_lock);
    completionHandler(NSURLSessionResponseAllow);
    return;
  }
  task.rejected = YES;
  os_unfair_lock_unlock(&task->_lock);
  completionHandler(NSURLSessionResponseCancel);
}

- (void)URLSession:(NSURLSession *)session
          dataTask:(NSURLSessionDataTask *)dataTask
    didReceiveData:(NSData *)data {
  (void)session;
  SaplingControlledHTTPTask *task = [self lookupTask:dataTask];
  if (task == nil || [task isCancelled]) {
    [dataTask cancel];
    return;
  }
  os_unfair_lock_lock(&task->_lock);
  if (task.rejected || task.buffer == nil || data.length > task.maxBytes - task.buffer.length) {
    task.rejected = YES;
    task.buffer = nil;
    os_unfair_lock_unlock(&task->_lock);
    [dataTask cancel];
    return;
  }
  [task.buffer appendData:data];
  os_unfair_lock_unlock(&task->_lock);
}

- (void)URLSession:(NSURLSession *)session
                    task:(NSURLSessionTask *)sessionTask
    didCompleteWithError:(NSError *)error {
  (void)session;
  NSNumber *key = @(sessionTask.taskIdentifier);
  os_unfair_lock_lock(&_lock);
  SaplingControlledHTTPTask *task = _tasks[key];
  [_tasks removeObjectForKey:key];
  os_unfair_lock_unlock(&_lock);
  if (task == nil) {
    return;
  }
  os_unfair_lock_lock(&task->_lock);
  NSData *payload = (error == nil && !task.rejected && task.buffer.length > 0) ? task.buffer : nil;
  task.buffer = nil;
  os_unfair_lock_unlock(&task->_lock);
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
    @autoreleasepool {
      [task finishWithData:payload];
    }
  });
}
@end

void SPLSetControlledHTTPFetcher(SPLControlledHTTPFetchFn fetchFn, SPLControlledHTTPFreeFn freeFn) {
  os_unfair_lock_lock(&gFetcherHookLock);
  if (fetchFn != NULL && freeFn != NULL) {
    gFetchHook = fetchFn;
    gFreeHook = freeFn;
  } else {
    gFetchHook = NULL;
    gFreeHook = NULL;
  }
  os_unfair_lock_unlock(&gFetcherHookLock);
}

id SPLFetchControlledHTTPData(NSURL *url, NSUInteger maxBytes, void (^completion)(NSData *data)) {
  return [[SaplingControlledHTTPClient shared] fetchURL:url
                                               maxBytes:maxBytes
                                             completion:completion];
}

void SPLCancelControlledHTTPTask(id task) {
  if ([task isKindOfClass:[SaplingControlledHTTPTask class]]) {
    [(SaplingControlledHTTPTask *)task cancel];
  }
}
