#import "list_helpers.h"
#import "motion.h"
#import "sapling_internal.h"

#include <math.h>

#import <objc/runtime.h>

static const void *const kScrollBottomObserverKey = (const void *)&kScrollBottomObserverKey;
static const void *const kScrollViewportObserverKey = (const void *)&kScrollViewportObserverKey;
static const void *const kScrollHeightConstraintKey = (const void *)&kScrollHeightConstraintKey;

@interface SaplingHorizontalScrollView : NSScrollView
@end

@implementation SaplingHorizontalScrollView
- (void)scrollWheel:(NSEvent *)event {
  CGFloat dx = event.scrollingDeltaX;
  CGFloat dy = event.scrollingDeltaY;
  if (fabs(dx) < 0.01 && fabs(dy) > 0.01) {
    CGFloat step = event.hasPreciseScrollingDeltas ? dy : dy * 12.0;
    NSClipView *clip = self.contentView;
    NSView *doc = self.documentView;
    CGFloat maxX = doc != nil ? fmax(0.0, NSWidth(doc.bounds) - NSWidth(clip.bounds)) : 0.0;
    CGFloat nextX = SPLClamp(clip.bounds.origin.x - step, 0.0, maxX);
    [clip scrollToPoint:NSMakePoint(nextX, clip.bounds.origin.y)];
    [self reflectScrolledClipView:clip];
    return;
  }
  [super scrollWheel:event];
}
@end

@interface SaplingScrollBottomObserver : NSObject
@property(nonatomic, weak) NSScrollView *scroll;
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, assign) CGFloat lastDocHeight;
@property(nonatomic, assign) BOOL firedForHeight;
@end

@implementation SaplingScrollBottomObserver
- (void)dealloc {
  [[NSNotificationCenter defaultCenter] removeObserver:self];
}

- (void)checkBottom:(NSNotification *)note {
  (void)note;
  NSScrollView *s = self.scroll;
  if (s == nil) {
    return;
  }
  NSRect clip = s.contentView.bounds;
  NSView *doc = s.documentView;
  CGFloat docH = doc != nil ? NSHeight(doc.bounds) : 0.0;
  if (fabs(docH - self.lastDocHeight) > 1.0) {
    self.lastDocHeight = docH;
    self.firedForHeight = NO;
  }
  CGFloat clipH = NSHeight(clip);
  if (docH > clipH + 12.0 && NSMaxY(clip) >= docH - 36.0) {
    if (!self.firedForHeight && self.handler != 0) {
      self.firedForHeight = YES;
      SPLPostEvent(self.handler, "");
    }
  } else if (NSMaxY(clip) < docH - 80.0) {
    self.firedForHeight = NO;
  }
}

- (void)onDocFrameChanged:(NSNotification *)note {
  (void)note;
  NSView *doc = self.scroll.documentView;
  CGFloat docH = doc != nil ? NSHeight(doc.bounds) : 0.0;
  if (fabs(docH - self.lastDocHeight) > 1.0) {
    self.lastDocHeight = docH;
    self.firedForHeight = NO;
  }
}
@end

@interface SaplingScrollViewportObserver : NSObject
@property(nonatomic, weak) NSScrollView *scroll;
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, assign) CGFloat lastReportedY;
@property(nonatomic, assign) CGFloat lastReportedH;
@property(nonatomic, assign) BOOL hasReported;
@property(nonatomic, assign) BOOL pendingDispatch;
@end

@implementation SaplingScrollViewportObserver
- (void)dealloc {
  [[NSNotificationCenter defaultCenter] removeObserver:self];
}

- (void)checkViewport:(NSNotification *)note {
  (void)note;
  NSScrollView *s = self.scroll;
  if (s == nil) {
    return;
  }
  NSRect clip = s.contentView.bounds;
  CGFloat y = fmax(0.0, clip.origin.y);
  CGFloat h = NSHeight(clip);
  if (h <= 0.0) {
    return;
  }
  NSView *doc = s.documentView;
  CGFloat maxY = doc != nil ? fmax(0.0, NSHeight(doc.bounds) - h) : 0.0;
  BOOL atTopEdge = (y <= 0.5 && self.lastReportedY > 0.5);
  BOOL atBottomEdge = (maxY > 0.5 && y >= maxY - 1.0 && self.lastReportedY < maxY - 1.0);
  if (!self.hasReported || fabs(y - self.lastReportedY) >= 24.0 ||
      fabs(h - self.lastReportedH) >= 2.0 || atTopEdge || atBottomEdge) {
    if (!self.pendingDispatch && self.handler != 0) {
      self.pendingDispatch = YES;
      SPLPostEvent(self.handler, "");
    }
  }
}
@end

int64_t SPLScrollCreate(int64_t documentHandle, double maxHeight) {
  NSView *doc = SPLResolveView(documentHandle);
  if (doc == nil) {
    return 0;
  }
  NSScrollView *scroll = [[NSScrollView alloc] init];
  scroll.translatesAutoresizingMaskIntoConstraints = NO;
  scroll.hasVerticalScroller = YES;
  scroll.scrollerStyle = NSScrollerStyleOverlay;
  scroll.drawsBackground = NO;
  scroll.borderType = NSNoBorder;
  scroll.autohidesScrollers = YES;
  scroll.wantsLayer = YES;
  scroll.contentView.wantsLayer = YES;

  SaplingFlippedView *container = [[SaplingFlippedView alloc] init];
  container.translatesAutoresizingMaskIntoConstraints = NO;
  doc.translatesAutoresizingMaskIntoConstraints = NO;
  [container addSubview:doc];
  [NSLayoutConstraint activateConstraints:@[
    [doc.topAnchor constraintEqualToAnchor:container.topAnchor],
    [doc.leadingAnchor constraintEqualToAnchor:container.leadingAnchor],
    [doc.trailingAnchor constraintEqualToAnchor:container.trailingAnchor],
    [doc.bottomAnchor constraintEqualToAnchor:container.bottomAnchor],
  ]];
  scroll.documentView = container;
  [container.widthAnchor constraintEqualToAnchor:scroll.contentView.widthAnchor].active = YES;
  if (maxHeight > 0.0) {
    NSLayoutConstraint *hc = [scroll.heightAnchor constraintEqualToConstant:maxHeight];
    hc.active = YES;
    objc_setAssociatedObject(scroll, kScrollHeightConstraintKey, hc,
                             OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
  return SPLPutHandle(scroll);
}

int64_t SPLHScrollCreate(int64_t documentHandle, double height) {
  NSView *doc = SPLResolveView(documentHandle);
  if (doc == nil) {
    return 0;
  }
  SaplingHorizontalScrollView *scroll = [[SaplingHorizontalScrollView alloc] init];
  scroll.translatesAutoresizingMaskIntoConstraints = NO;
  scroll.hasHorizontalScroller = YES;
  scroll.hasVerticalScroller = NO;
  scroll.scrollerStyle = NSScrollerStyleOverlay;
  scroll.autohidesScrollers = YES;
  scroll.drawsBackground = NO;
  scroll.borderType = NSNoBorder;
  scroll.horizontalScroller.controlSize = NSControlSizeSmall;
  [scroll setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
  [scroll setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow
                                   forOrientation:NSLayoutConstraintOrientationHorizontal];

  SaplingFlippedView *container = [[SaplingFlippedView alloc] init];
  container.translatesAutoresizingMaskIntoConstraints = NO;
  doc.translatesAutoresizingMaskIntoConstraints = NO;
  [container addSubview:doc];
  [NSLayoutConstraint activateConstraints:@[
    [doc.leadingAnchor constraintEqualToAnchor:container.leadingAnchor],
    [doc.trailingAnchor constraintLessThanOrEqualToAnchor:container.trailingAnchor],
    [doc.topAnchor constraintEqualToAnchor:container.topAnchor],
  ]];
  scroll.documentView = container;
  [container.heightAnchor constraintEqualToAnchor:scroll.contentView.heightAnchor].active = YES;
  [container.widthAnchor constraintGreaterThanOrEqualToAnchor:doc.widthAnchor].active = YES;
  [container.widthAnchor constraintGreaterThanOrEqualToAnchor:scroll.contentView.widthAnchor]
      .active = YES;
  if (height > 0.0) {
    [scroll.heightAnchor constraintEqualToConstant:height].active = YES;
  }
  return SPLPutHandle(scroll);
}

void SPLScrollSetHeight(int64_t scrollHandle, double height) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  NSLayoutConstraint *hc = objc_getAssociatedObject(scroll, kScrollHeightConstraintKey);
  if (hc == nil) {
    if (height >= 0.0) {
      hc = [scroll.heightAnchor constraintEqualToConstant:height];
      hc.active = YES;
      objc_setAssociatedObject(scroll, kScrollHeightConstraintKey, hc,
                               OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    return;
  }
  if (fabs(hc.constant - height) <= 0.5) {
    return;
  }
  if (SPLViewEffectivelyVisible(scroll) && !SPLReduceMotion()) {
    BOOL growing = height > hc.constant;
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = growing ? kSaplingMotionSlow : kSaplingMotionSlowExit;
          ctx.timingFunction = growing ? SPLEaseEnter() : SPLEaseExit();
          ctx.allowsImplicitAnimation = YES;
          hc.animator.constant = height;
        }
        completionHandler:nil];
  } else {
    hc.constant = height;
  }
}

void SPLScrollReveal(int64_t scrollHandle, int64_t targetHandle) {
  id obj = SPLGetHandle(scrollHandle);
  NSView *target = SPLResolveView(targetHandle);
  if (![obj isKindOfClass:[NSScrollView class]] || target == nil) {
    return;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  if (scroll.documentView == nil || ![target isDescendantOf:scroll.documentView]) {
    return;
  }
  NSRect rect = [scroll.documentView convertRect:target.bounds fromView:target];
  [scroll.documentView scrollRectToVisible:rect];
}

void SPLScrollOnBottom(int64_t scrollHandle, uint64_t handler) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  SaplingScrollBottomObserver *obs = [[SaplingScrollBottomObserver alloc] init];
  obs.scroll = scroll;
  obs.handler = handler;
  scroll.contentView.postsBoundsChangedNotifications = YES;
  [[NSNotificationCenter defaultCenter] addObserver:obs
                                           selector:@selector(checkBottom:)
                                               name:NSViewBoundsDidChangeNotification
                                             object:scroll.contentView];
  if (scroll.documentView != nil) {
    scroll.documentView.postsFrameChangedNotifications = YES;
    [[NSNotificationCenter defaultCenter] addObserver:obs
                                             selector:@selector(onDocFrameChanged:)
                                                 name:NSViewFrameDidChangeNotification
                                               object:scroll.documentView];
  }
  objc_setAssociatedObject(scroll, kScrollBottomObserverKey, obs,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

void SPLScrollOnViewport(int64_t scrollHandle, uint64_t handler) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  SaplingScrollViewportObserver *obs = [[SaplingScrollViewportObserver alloc] init];
  obs.scroll = scroll;
  obs.handler = handler;
  scroll.contentView.postsBoundsChangedNotifications = YES;
  scroll.contentView.postsFrameChangedNotifications = YES;
  [[NSNotificationCenter defaultCenter] addObserver:obs
                                           selector:@selector(checkViewport:)
                                               name:NSViewBoundsDidChangeNotification
                                             object:scroll.contentView];
  [[NSNotificationCenter defaultCenter] addObserver:obs
                                           selector:@selector(checkViewport:)
                                               name:NSViewFrameDidChangeNotification
                                             object:scroll.contentView];
  objc_setAssociatedObject(scroll, kScrollViewportObserverKey, obs,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  [obs checkViewport:nil];
}

double SPLScrollConsumeViewportY(int64_t scrollHandle) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return 0.0;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  NSRect clip = scroll.contentView.bounds;
  CGFloat y = fmax(0.0, clip.origin.y);
  CGFloat h = fmax(0.0, NSHeight(clip));
  SaplingScrollViewportObserver *obs = objc_getAssociatedObject(scroll, kScrollViewportObserverKey);
  if (obs != nil) {
    obs.pendingDispatch = NO;
    obs.lastReportedY = y;
    obs.lastReportedH = h;
    obs.hasReported = YES;
  }
  return (double)y;
}

double SPLScrollViewportHeight(int64_t scrollHandle) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return 0.0;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  return fmax(0.0, NSHeight(scroll.contentView.bounds));
}

void SPLScrollSetOffset(int64_t scrollHandle, double offsetY) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  NSClipView *clip = scroll.contentView;
  NSView *doc = scroll.documentView;
  CGFloat maxY = doc != nil ? fmax(0.0, NSHeight(doc.bounds) - NSHeight(clip.bounds)) : 0.0;
  CGFloat y = SPLClamp(offsetY, 0.0, maxY);
  [clip scrollToPoint:NSMakePoint(clip.bounds.origin.x, y)];
  [scroll reflectScrolledClipView:clip];
}

void SPLScrollRevealRange(int64_t scrollHandle, double topY, double height) {
  id obj = SPLGetHandle(scrollHandle);
  if (![obj isKindOfClass:[NSScrollView class]]) {
    return;
  }
  NSScrollView *scroll = (NSScrollView *)obj;
  if (scroll.documentView == nil) {
    return;
  }
  [scroll layoutSubtreeIfNeeded];
  [scroll.documentView
      scrollRectToVisible:NSMakeRect(0.0, fmax(0.0, topY), 8.0, fmax(1.0, height))];
}
