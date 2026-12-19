#import "motion.h"
#import "sapling_internal.h"

#include <math.h>

static BOOL gSuppressPanelDismiss = NO;
static const CGFloat kPanelPadX = 32.0;
static const CGFloat kPanelPadTop = 22.0;
static const CGFloat kPanelPadBottom = 48.0;

@interface SaplingPanel : NSPanel <NSWindowDelegate>
@property(nonatomic, assign) uint64_t dismissHandler;
@property(nonatomic, assign) CGFloat targetWidth;
@property(nonatomic, assign) CGFloat topAnchorRatio;
@property(nonatomic, strong) NSView *hostedView;
@property(nonatomic, assign) uint64_t animToken;
@property(nonatomic, assign) BOOL logicalVisible;
@property(nonatomic, assign) BOOL dismissPending;
@property(nonatomic, strong) id globalClickMonitor;
@property(nonatomic, assign) CGFloat targetHeight;
@property(nonatomic, assign) CGFloat anchorX;
@property(nonatomic, assign) CGFloat anchorTopY;
@property(nonatomic, assign) BOOL suppressNextShowAnim;
@end

static NSHashTable<SaplingPanel *> *gLivePanels = nil;
static NSMutableArray<SaplingPanel *> *gParkedPanels = nil;

@implementation SaplingPanel
- (void)dealloc {
  [self removeGlobalClickMonitor];
}

- (BOOL)canBecomeKeyWindow {
  return YES;
}

- (BOOL)canBecomeMainWindow {
  return NO;
}

- (void)requestDismiss {
  if (!gSuppressPanelDismiss && !self.dismissPending && self.logicalVisible && self.isVisible &&
      self.dismissHandler != 0) {
    self.dismissPending = YES;
    SPLPostEvent(self.dismissHandler, "");
  }
}

- (void)installGlobalClickMonitor {
  if (self.globalClickMonitor != nil) {
    return;
  }
  __weak SaplingPanel *weakSelf = self;
  NSEventMask mask =
      NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown | NSEventMaskOtherMouseDown;
  self.globalClickMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:mask
                                                                   handler:^(NSEvent *event) {
                                                                     (void)event;
                                                                     [weakSelf requestDismiss];
                                                                   }];
}

- (void)removeGlobalClickMonitor {
  if (self.globalClickMonitor != nil) {
    [NSEvent removeMonitor:self.globalClickMonitor];
    self.globalClickMonitor = nil;
  }
}

- (BOOL)pointInsideVisibleSurface:(NSPoint)windowPoint {
  if (self.hostedView == nil) {
    return NO;
  }
  BOOL foundAny = NO;
  if (SPLHitVisibleSurface(self.hostedView, windowPoint, &foundAny)) {
    return YES;
  }
  if (!foundAny) {
    NSPoint local = [self.hostedView convertPoint:windowPoint fromView:nil];
    return NSPointInRect(local, self.hostedView.bounds);
  }
  return NO;
}

- (void)sendEvent:(NSEvent *)event {
  NSEventType type = event.type;
  if (self.logicalVisible &&
      (type == NSEventTypeLeftMouseDown || type == NSEventTypeRightMouseDown ||
       type == NSEventTypeOtherMouseDown)) {
    if (![self pointInsideVisibleSurface:event.locationInWindow]) {
      [self requestDismiss];
      return;
    }
  }
  [super sendEvent:event];
}

- (void)cancelOperation:(id)sender {
  (void)sender;
  [self requestDismiss];
}

- (void)keyDown:(NSEvent *)event {
  NSEventModifierFlags mods =
      event.modifierFlags &
      (NSEventModifierFlagCommand | NSEventModifierFlagOption | NSEventModifierFlagControl);
  if (event.keyCode == 53 && mods == 0) {
    [self requestDismiss];
    return;
  }
  [super keyDown:event];
}

- (void)windowDidResignKey:(NSNotification *)notification {
  (void)notification;
  [self requestDismiss];
}

- (void)windowDidResize:(NSNotification *)notification {
  (void)notification;
  [self invalidateShadow];
}
@end

void SPLPanelSetDismissSuppressed(bool suppressed) {
  gSuppressPanelDismiss = suppressed ? YES : NO;
  if (!gSuppressPanelDismiss) {
    for (SaplingPanel *panel in gLivePanels) {
      if (panel.logicalVisible && panel.isVisible && !panel.isKeyWindow && NSApp.keyWindow == nil) {
        [panel makeKeyWindow];
      }
    }
  }
}

static void RefreshPanelAnchor(SaplingPanel *panel) {
  NSScreen *screen =
      [NSScreen mainScreen] != nil ? [NSScreen mainScreen] : NSScreen.screens.firstObject;
  NSRect visible = screen != nil ? screen.visibleFrame : NSMakeRect(0.0, 0.0, 1440.0, 900.0);
  panel.anchorX = NSMinX(visible) + floor((NSWidth(visible) - panel.targetWidth) * 0.5);
  panel.anchorTopY = NSMinY(visible) + floor(NSHeight(visible) * panel.topAnchorRatio);
}

static NSRect PanelFrameForHeight(SaplingPanel *panel, CGFloat contentHeight) {
  return NSMakeRect(panel.anchorX - kPanelPadX, panel.anchorTopY - contentHeight - kPanelPadBottom,
                    panel.targetWidth + (kPanelPadX * 2.0),
                    contentHeight + kPanelPadTop + kPanelPadBottom);
}

static CATransform3D HostTransform(CALayer *layer, CGFloat scale, CGFloat dyScreenUp) {
  return SPLCenteredTransform(layer.bounds, scale, 0.0, SPLLayerDy(layer, -dyScreenUp));
}

static void ResetLayerTransform(CALayer *layer) {
  if (layer == nil) {
    return;
  }
  [layer removeAnimationForKey:@"saplingPanelTransform"];
  layer.transform = CATransform3DIdentity;
}

BOOL SPLPanelTryPark(id obj) {
  if (![obj isKindOfClass:[SaplingPanel class]]) {
    return NO;
  }
  if (gParkedPanels == nil) {
    gParkedPanels = [[NSMutableArray alloc] init];
  }
  SaplingPanel *panel = (SaplingPanel *)obj;
  panel.dismissHandler = 0;
  panel.dismissPending = NO;
  panel.suppressNextShowAnim = panel.logicalVisible && panel.isVisible;
  [gParkedPanels addObject:panel];
  return YES;
}

void SPLPanelFlushRecycled(void) {
  for (SaplingPanel *panel in gParkedPanels) {
    panel.dismissHandler = 0;
    panel.logicalVisible = NO;
    [panel removeGlobalClickMonitor];
    [panel orderOut:nil];
    panel.hostedView = nil;
    panel.contentView = nil;
  }
  [gParkedPanels removeAllObjects];
}

int64_t SPLPanelCreate(double width, double topAnchorRatio, uint64_t dismissHandler) {
  CGFloat w = width > 0.0 ? (CGFloat)width : 600.0;
  CGFloat ratio = (topAnchorRatio > 0.0 && topAnchorRatio <= 1.0) ? (CGFloat)topAnchorRatio : 0.78;
  if (gParkedPanels.count > 0) {
    SaplingPanel *panel = gParkedPanels.firstObject;
    [gParkedPanels removeObjectAtIndex:0];
    panel.targetWidth = w;
    panel.topAnchorRatio = ratio;
    panel.contentMinSize =
        NSMakeSize(w + (kPanelPadX * 2.0), 48.0 + kPanelPadTop + kPanelPadBottom);
    panel.contentMaxSize = NSMakeSize(w + (kPanelPadX * 2.0), 4000.0);
    panel.dismissHandler = dismissHandler;
    panel.dismissPending = NO;
    RefreshPanelAnchor(panel);
    return SPLPutHandle(panel);
  }
  NSRect initial =
      NSMakeRect(0.0, 0.0, w + (kPanelPadX * 2.0), 48.0 + kPanelPadTop + kPanelPadBottom);
  SaplingPanel *panel = [[SaplingPanel alloc]
      initWithContentRect:initial
                styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                  backing:NSBackingStoreBuffered
                    defer:NO];
  panel.targetWidth = w;
  panel.topAnchorRatio = ratio;
  panel.targetHeight = 48.0;
  panel.contentMinSize = NSMakeSize(w + (kPanelPadX * 2.0), 48.0 + kPanelPadTop + kPanelPadBottom);
  panel.contentMaxSize = NSMakeSize(w + (kPanelPadX * 2.0), 4000.0);
  panel.animationBehavior = NSWindowAnimationBehaviorNone;
  panel.dismissHandler = dismissHandler;
  panel.delegate = panel;
  panel.level = NSFloatingWindowLevel;
  panel.backgroundColor = [NSColor clearColor];
  panel.opaque = NO;
  panel.hasShadow = NO;
  panel.hidesOnDeactivate = NO;
  panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                             NSWindowCollectionBehaviorFullScreenAuxiliary |
                             NSWindowCollectionBehaviorTransient;
  panel.releasedWhenClosed = NO;
  RefreshPanelAnchor(panel);
  if (gLivePanels == nil) {
    gLivePanels = [NSHashTable weakObjectsHashTable];
  }
  [gLivePanels addObject:panel];
  return SPLPutHandle(panel);
}

void SPLPanelSetContent(int64_t panelHandle, int64_t viewHandle) {
  id panelObj = SPLGetHandle(panelHandle);
  NSView *view = SPLResolveView(viewHandle);
  if (![panelObj isKindOfClass:[SaplingPanel class]] || view == nil) {
    return;
  }
  SaplingPanel *panel = (SaplingPanel *)panelObj;
  RefreshPanelAnchor(panel);

  NSView *host = SPLPanelCreateHostView(NSMakeRect(0.0, 0.0, panel.targetWidth + (kPanelPadX * 2.0),
                                                   48.0 + kPanelPadTop + kPanelPadBottom));

  view.translatesAutoresizingMaskIntoConstraints = NO;
  [host addSubview:view];
  [NSLayoutConstraint activateConstraints:@[
    [view.topAnchor constraintEqualToAnchor:host.topAnchor constant:kPanelPadTop],
    [view.leadingAnchor constraintEqualToAnchor:host.leadingAnchor constant:kPanelPadX],
    [view.trailingAnchor constraintEqualToAnchor:host.trailingAnchor constant:-kPanelPadX],
  ]];

  panel.hostedView = view;
  panel.contentView = host;
  [host layoutSubtreeIfNeeded];
  CGFloat h = fmax(48.0, view.fittingSize.height);
  panel.targetHeight = h;
  [panel setFrame:PanelFrameForHeight(panel, h) display:NO];
}

void SPLPanelResizeHeight(int64_t panelHandle, double height, bool animated) {
  id panelObj = SPLGetHandle(panelHandle);
  if (![panelObj isKindOfClass:[SaplingPanel class]]) {
    return;
  }
  SaplingPanel *panel = (SaplingPanel *)panelObj;
  CGFloat h = 48.0;
  if (height > 0.0) {
    h = fmax(48.0, (CGFloat)height);
  } else if (panel.hostedView != nil) {
    [panel.hostedView layoutSubtreeIfNeeded];
    h = fmax(48.0, panel.hostedView.fittingSize.height);
  }
  panel.targetHeight = h;

  NSRect next = PanelFrameForHeight(panel, h);
  if (!panel.logicalVisible || !panel.isVisible) {
    [panel setFrame:next display:NO];
    return;
  }

  CGFloat delta = next.size.height - panel.frame.size.height;
  if (fabs(delta) < 0.5 && fabs(panel.frame.origin.y - next.origin.y) < 0.5) {
    return;
  }

  if (SPLHotIsRestoring()) {
    animated = false;
  }
  if (animated && !SPLReduceMotion()) {
    NSTimeInterval dur = delta > 0 ? kSaplingMotionSlow : kSaplingMotionSlowExit;
    CAMediaTimingFunction *tf = delta > 0 ? SPLEaseEnter() : SPLEaseExit();
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = dur;
          ctx.timingFunction = tf;
          ctx.allowsImplicitAnimation = YES;
          [panel.animator setFrame:next display:YES];
        }
        completionHandler:^{
          [panel invalidateShadow];
        }];
  } else {
    [panel setFrame:next display:YES];
    [panel invalidateShadow];
  }
}

void SPLPanelShow(int64_t panelHandle, bool animated) {
  id panelObj = SPLGetHandle(panelHandle);
  if (![panelObj isKindOfClass:[SaplingPanel class]]) {
    return;
  }
  SaplingPanel *panel = (SaplingPanel *)panelObj;
  if (panel.suppressNextShowAnim || SPLHotIsRestoring()) {
    panel.suppressNextShowAnim = NO;
    animated = false;
  }
  uint64_t token = ++panel.animToken;
  BOOL wasVisible = panel.isVisible && panel.alphaValue > 0.02;
  panel.logicalVisible = YES;
  panel.dismissPending = NO;
  [panel installGlobalClickMonitor];
  RefreshPanelAnchor(panel);

  CGFloat h = panel.targetHeight;
  if (h < 48.0) {
    if (panel.hostedView != nil) {
      [panel.hostedView layoutSubtreeIfNeeded];
    }
    h = panel.hostedView != nil ? fmax(48.0, panel.hostedView.fittingSize.height) : 48.0;
    panel.targetHeight = h;
  }

  NSView *host = panel.contentView;
  host.wantsLayer = YES;
  if (host.layer != nil) {
    host.layer.masksToBounds = NO;
  }

  NSRect finalRect = PanelFrameForHeight(panel, h);
  if (animated) {
    BOOL reduceMotion = SPLReduceMotion();
    if (!wasVisible) {
      panel.alphaValue = 0.0;
    }
    [panel setFrame:finalRect display:YES];
    [host layoutSubtreeIfNeeded];
    [panel makeKeyAndOrderFront:nil];

    if (!reduceMotion && host.layer != nil) {
      CATransform3D fromT = (wasVisible && host.layer.presentationLayer != nil)
                                ? host.layer.presentationLayer.transform
                                : HostTransform(host.layer, 0.885, 14.0);
      ResetLayerTransform(host.layer);

      CASpringAnimation *spring = SPLSpringAnimation(
          @"transform", [NSValue valueWithCATransform3D:fromT],
          [NSValue valueWithCATransform3D:CATransform3DIdentity],
          wasVisible ? kSaplingPanelReenter : kSaplingPanelIntro, kSaplingPanelBounce);
      spring.removedOnCompletion = YES;
      [host.layer addAnimation:spring forKey:@"saplingPanelTransform"];

      if (!wasVisible) {
        SPLAnimatePanelEntranceViews(panel.hostedView, host.layer);
      }
    } else {
      ResetLayerTransform(host.layer);
    }

    NSTimeInterval baseAlpha = reduceMotion ? kSaplingMotionSlow : 0.28;
    NSTimeInterval alphaDur =
        wasVisible ? fmax(0.08, baseAlpha * (1.0 - panel.alphaValue)) : baseAlpha;
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = alphaDur;
          ctx.timingFunction = SPLEaseStandard();
          panel.animator.alphaValue = 1.0;
        }
        completionHandler:^{
          if (panel.animToken == token) {
            [panel invalidateShadow];
          }
        }];
  } else {
    ResetLayerTransform(host.layer);
    panel.alphaValue = 1.0;
    [panel setFrame:finalRect display:YES];
    if (wasVisible && SPLHotIsRestoring() && !panel.isKeyWindow) {
      [panel orderFrontRegardless];
    } else {
      [panel makeKeyAndOrderFront:nil];
    }
    [panel invalidateShadow];
  }
}

void SPLPanelHide(int64_t panelHandle) {
  id panelObj = SPLGetHandle(panelHandle);
  if (![panelObj isKindOfClass:[SaplingPanel class]]) {
    return;
  }
  SaplingPanel *panel = (SaplingPanel *)panelObj;
  panel.dismissPending = NO;
  [panel removeGlobalClickMonitor];
  if (!panel.logicalVisible) {
    return;
  }
  uint64_t token = ++panel.animToken;
  panel.logicalVisible = NO;
  if (!panel.isVisible) {
    [panel orderOut:nil];
    panel.alphaValue = 1.0;
    return;
  }

  BOOL reduceMotion = SPLReduceMotion();
  NSView *host = panel.contentView;
  host.wantsLayer = YES;
  if (!reduceMotion && host.layer != nil) {
    CATransform3D fromT = host.layer.presentationLayer != nil
                              ? host.layer.presentationLayer.transform
                              : CATransform3DIdentity;
    [host.layer removeAnimationForKey:@"saplingPanelTransform"];
    CABasicAnimation *scale = [CABasicAnimation animationWithKeyPath:@"transform"];
    scale.fromValue = [NSValue valueWithCATransform3D:fromT];
    scale.toValue = [NSValue valueWithCATransform3D:HostTransform(host.layer, 0.96, 6.0)];
    scale.duration = kSaplingMotionSlowExit;
    scale.timingFunction = SPLEaseExit();
    scale.fillMode = kCAFillModeForwards;
    scale.removedOnCompletion = NO;
    [host.layer addAnimation:scale forKey:@"saplingPanelTransform"];
  }

  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = kSaplingMotionSlowExit;
        ctx.timingFunction = SPLEaseExit();
        panel.animator.alphaValue = 0.0;
      }
      completionHandler:^{
        if (panel.animToken == token) {
          [panel orderOut:nil];
          panel.alphaValue = 1.0;
          ResetLayerTransform(host.layer);
          [panel setFrame:PanelFrameForHeight(panel, panel.targetHeight) display:NO];
        }
      }];
}

bool SPLPanelIsVisible(int64_t panelHandle) {
  id panelObj = SPLGetHandle(panelHandle);
  if (![panelObj isKindOfClass:[SaplingPanel class]]) {
    return false;
  }
  return ((SaplingPanel *)panelObj).logicalVisible ? true : false;
}
