//
//  SuaraBridge.m
//  Suara
//

#import "SuaraBridge.h"
#import "KeyboardSupport.h"
#import "Logger.h"
#import "suara.h"

static NSString *const kMicManualKey = @"suara.micStartsByHand";
static const short kVirtualKeyF1 = 0x70;
enum { kMaxMonitors = 12 };     // Sunshine's shortcuts stop at F13; so does the keyboard

@implementation SuaraBridge {
    __weak UIViewController *_owner;
    NSString *_host;
    NSString *_codeKey;
    NSString *_declinedKey;
    SuaraLink *_link;           // guarded by self: the microphone's queue uses it too
    NSTimer *_timer;
    uint32_t _revision;
    NSInteger _chosen;          // the monitor last switched to from here; -1 when not known
}

+ (BOOL)micStartsWithStream {
    return ![[NSUserDefaults standardUserDefaults] boolForKey:kMicManualKey];
}

+ (void)setMicStartsWithStream:(BOOL)on {
    [[NSUserDefaults standardUserDefaults] setBool:!on forKey:kMicManualKey];
}

- (instancetype)initWithOwner:(UIViewController *)owner host:(NSString *)host hostId:(NSString *)hostId {
    self = [super init];
    _owner = owner;
    _host = [host copy];
    _codeKey = [@"suara.code." stringByAppendingString:hostId];
    _declinedKey = [@"suara.declined." stringByAppendingString:hostId];
    _chosen = -1;

    _monitorButton = [UIButton buttonWithType:UIButtonTypeCustom];
    CGFloat size = 52;
    _monitorButton.bounds = CGRectMake(0, 0, size, size);
    _monitorButton.layer.cornerRadius = size / 2;
    _monitorButton.layer.borderColor = [UIColor colorWithWhite:1 alpha:0.35].CGColor;
    _monitorButton.layer.borderWidth = 1;
    _monitorButton.backgroundColor = [UIColor colorWithWhite:0 alpha:0.55];
    _monitorButton.tintColor = [UIColor whiteColor];
    UIImageSymbolConfiguration *shape = [UIImageSymbolConfiguration configurationWithPointSize:20 weight:UIImageSymbolWeightSemibold];
    [_monitorButton setImage:[UIImage systemImageNamed:@"display.2" withConfiguration:shape] forState:UIControlStateNormal];
    _monitorButton.accessibilityLabel = @"Switch monitor";
    _monitorButton.showsMenuAsPrimaryAction = YES;
    _monitorButton.hidden = YES;
    return self;
}

- (void)dealloc {
    [_timer invalidate];
    suara_stop(_link);
}

- (NSString *)code {
    return [[NSUserDefaults standardUserDefaults] stringForKey:_codeKey];
}

- (BOOL)paired {
    return self.code != nil;
}

- (BOOL)linked {
    @synchronized (self) {
        return suara_connected(_link);
    }
}

- (void)start {
    if (self.code == nil) {
        if (![[NSUserDefaults standardUserDefaults] boolForKey:_declinedKey]) {
            [self askForCode];
        }
        return;
    }
    @synchronized (self) {
        if (_link != NULL) return;
        _link = suara_start(_host.UTF8String, SUARA_PORT, self.code.UTF8String, UIDevice.currentDevice.name.UTF8String);
    }
    _revision = 0;
    __weak SuaraBridge *weakSelf = self;
    _timer = [NSTimer timerWithTimeInterval:0.5 repeats:YES block:^(NSTimer *t) {
        [weakSelf poll];
    }];
    [[NSRunLoop mainRunLoop] addTimer:_timer forMode:NSRunLoopCommonModes];
}

- (void)stop {
    [_timer invalidate];
    _timer = nil;
    @synchronized (self) {
        suara_stop(_link);
        _link = NULL;
    }
    _monitorButton.hidden = YES;
}

- (void)pushPCM:(const int16_t *)pcm count:(NSUInteger)count {
    @synchronized (self) {
        suara_push(_link, pcm, count);
    }
}

- (void)poll {
    uint32_t now;
    @synchronized (self) {
        now = suara_revision(_link);
    }
    if (now == _revision) return;
    _revision = now;
    Log(LOG_I, @"Suara: the PC is %@", self.linked ? @"answering" : @"not answering");
    [self rebuildMonitors];
    if (self.changed) self.changed();
}

#pragma mark - Monitors

- (void)rebuildMonitors {
    SuaraMonitor m[kMaxMonitors];
    size_t n;
    @synchronized (self) {
        n = MIN(suara_monitors(_link, m, kMaxMonitors), (size_t)kMaxMonitors);
    }
    // Kept while the link is briefly down: Sunshine does the switching, and it is still there.
    _monitorButton.hidden = n < 2;
    __weak SuaraBridge *weakSelf = self;
    NSMutableArray<UIAction *> *items = [NSMutableArray array];
    for (size_t i = 0; i < n; i++) {
        uint8_t index = m[i].index;
        NSString *name = [NSString stringWithUTF8String:m[i].name] ?: @"Monitor";
        NSString *title = [NSString stringWithFormat:@"%d. %@ (%u × %u)%@", index + 1, name, m[i].width, m[i].height,
                           m[i].primary ? @", main" : @""];
        UIAction *a = [UIAction actionWithTitle:title image:[UIImage systemImageNamed:@"display"] identifier:nil
                                        handler:^(__kindof UIAction *sender) {
            [weakSelf switchTo:index];
        }];
        a.state = _chosen == index ? UIMenuElementStateOn : UIMenuElementStateOff;
        [items addObject:a];
    }
    _monitorButton.menu = [UIMenu menuWithTitle:@"Show monitor" children:items];
}

/// Sunshine's own shortcut: Ctrl+Alt+Shift+F1 is its first monitor, F2 its second.
- (void)switchTo:(uint8_t)index {
    Log(LOG_I, @"Suara: switching to monitor %d", index + 1);
    [KeyboardSupport sendChordWithVirtualKey:kVirtualKeyF1 + index
                               modifierFlags:UIKeyModifierControl | UIKeyModifierAlternate | UIKeyModifierShift];
    _chosen = index;
    [self rebuildMonitors];
}

#pragma mark - Pairing

- (void)askForCode {
    [self askForCode:@"To use this iPad's microphone on your PC, open Suara on the PC and type its pairing code here."];
}

- (void)askForCode:(NSString *)message {
    UIViewController *owner = _owner;
    if (owner == nil || owner.presentedViewController != nil) return;
    UIAlertController *ask = [UIAlertController alertControllerWithTitle:@"Pair with your PC" message:message
                                                          preferredStyle:UIAlertControllerStyleAlert];
    [ask addTextFieldWithConfigurationHandler:^(UITextField *f) {
        f.placeholder = @"ABCD-EFGH-JKMN-PQRS";
        f.autocapitalizationType = UITextAutocapitalizationTypeAllCharacters;
        f.autocorrectionType = UITextAutocorrectionTypeNo;
        f.spellCheckingType = UITextSpellCheckingTypeNo;
    }];
    __weak SuaraBridge *weakSelf = self;
    __weak UIAlertController *weakAsk = ask;
    [ask addAction:[UIAlertAction actionWithTitle:@"Not Now" style:UIAlertActionStyleCancel handler:^(UIAlertAction *a) {
        SuaraBridge *me = weakSelf;
        if (me != nil) [[NSUserDefaults standardUserDefaults] setBool:YES forKey:me->_declinedKey];
    }]];
    UIAlertAction *pair = [UIAlertAction actionWithTitle:@"Pair" style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
        SuaraBridge *me = weakSelf;
        if (me == nil) return;
        NSString *typed = weakAsk.textFields.firstObject.text ?: @"";
        if (!suara_code_ok(typed.UTF8String)) {
            // after this dialog has gone
            dispatch_async(dispatch_get_main_queue(), ^{
                [weakSelf askForCode:@"That code isn't complete. It has 16 letters and numbers, shown in Suara on the PC."];
            });
            return;
        }
        [[NSUserDefaults standardUserDefaults] setObject:typed forKey:me->_codeKey];
        [[NSUserDefaults standardUserDefaults] removeObjectForKey:me->_declinedKey];
        [me stop];
        [me start];
        if (me.changed) me.changed();
    }];
    [ask addAction:pair];
    ask.preferredAction = pair;
    [owner presentViewController:ask animated:YES completion:nil];
}

@end
